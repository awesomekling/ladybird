// Opens a window with a tab that the user looks at and one that they can switch to, which an extension can unload. The
// title of that tab tells how often the user has seen its page since the page was loaded.
async function openHiddenTab({ markup = "", isPrivate = false } = {}) {
    const extension = JSON.parse(await internals.loadTestExtension("unload-tabs"));
    if (isPrivate) await internals.setExtensionPrivateBrowsingAllowed(extension.id, true);
    const frame = document.createElement("iframe");
    frame.src = `moz-extension://${extension.uuid}/page.html`;
    await new Promise(resolve => {
        frame.onload = resolve;
        document.body.append(frame);
    });
    const call = (method, ...args) => {
        const { promise, resolve, reject } = Promise.withResolvers();
        const { port1, port2 } = new MessageChannel();
        port1.onmessage = ({ data }) => ("error" in data ? reject(new Error(data.error)) : resolve(data.result));
        frame.contentWindow.postMessage({ method, args }, "*", [port2]);
        return promise;
    };

    const report = async data => {
        const changes = { ...data, private: isPrivate, updateVisibility: true };
        return JSON.parse(await internals.reportWindowForTesting(JSON.stringify(changes)));
    };
    const newTab = isPrivate ? "private" : "new";
    const { window, tabs } = await report({ tabs: [newTab, newTab], current: 0 });
    const id = tabs[1];
    const select = current => report({ window, tabs, current });

    const server = httpTestServer().withEchoScope(uniqueID());
    const ownHostname = uniqueLocalhostHostname("hidden-tab");
    const createPage = async (path, { markup = "", hostname = ownHostname } = {}) => {
        const body = `<!DOCTYPE html>
            <script>
                let timesSeen = 0;
                const tellInTitle = () => {
                    if (!document.hidden) ++timesSeen;
                    document.title = (document.hidden ? "hidden" : "visible") + ", seen " + timesSeen + "x";
                };
                document.addEventListener("visibilitychange", tellInTitle);
                tellInTitle();
            </script>
            ${markup}`;
        const headers = { "Content-Type": "text/html", "Cache-Control": "no-store" };
        const url = new URL(await server.createEcho("GET", path, { status: 200, headers, body }));
        url.hostname = hostname;
        return url.href;
    };

    const tabThat = async isAsExpected => {
        for (;;) {
            const tab = await call("get", id);
            if (!tab.discarded && tab.status === "complete" && isAsExpected(tab)) return tab;
            await timeout(10);
        }
    };
    const requestCount = async url => (await fetch(server.recordedRequestCountURL(url))).json();
    let isRemoved = false;
    const tab = {
        call,
        id,
        createPage,
        url: await createPage("/page", { markup }),
        requestCount,
        async wasUnloaded() {
            return call("wasUnloaded", id);
        },
        async titleThatStartsWith(start, url) {
            const isAsExpected = tab => tab.title.startsWith(start) && (!url || tab.url === url);
            return (await tabThat(isAsExpected)).title;
        },
        async load(url) {
            await call("update", id, { url });
            await tabThat(tab => tab.url === url && tab.title);
        },
        async show() {
            await select(1);
            return tab.titleThatStartsWith("visible");
        },
        async hide() {
            await select(0);
            return tab.titleThatStartsWith("hidden");
        },
        async unload() {
            await call("discard", id);
            return (await call("get", id)).discarded;
        },
        async remove() {
            await call("remove", id);
            isRemoved = true;
        },
        async close() {
            if (!isRemoved) await tab.remove();
            await internals.unloadExtension(extension.id);
        },
    };
    await tab.load(tab.url);
    return tab;
}
