const unloadedTabs = new Set();
browser.tabs.onUpdated.addListener((id, { discarded }) => {
    if (discarded) unloadedTabs.add(id);
});

const methods = {
    async wasUnloaded(id) {
        return unloadedTabs.has(id);
    },
};

addEventListener("message", async ({ data: { method, args }, ports: [port] }) => {
    try {
        port.postMessage({ result: await (methods[method] ?? browser.tabs[method])(...args) });
    } catch (error) {
        port.postMessage({ error: String(error) });
    }
});
