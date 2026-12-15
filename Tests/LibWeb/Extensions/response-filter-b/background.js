// Attaches a filter to the requests of the test that name this extension, after the filter of the other extension,
// and appends " B" to the body.
browser.webRequest.onHeadersReceived.addListener(
    details => {
        if (!new URL(details.url).searchParams.getAll("f").includes(browser.runtime.id)) return;
        const filter = browser.webRequest.filterResponseData(details.requestId);
        filter.ondata = event => filter.write(event.data);
        filter.onstop = () => {
            filter.write(new TextEncoder().encode(" B"));
            filter.close();
        };
    },
    { urls: ["*://*.responsefilter.localhost/*"] },
    ["blocking"]
);
