const proxies = document.querySelector("#proxies");
const addProxy = document.querySelector("#add-proxy");
const proxyDialog = document.querySelector("#proxy-dialog");
const proxyDialogTitle = document.querySelector("#proxy-dialog-title");
const proxyForm = document.querySelector("#proxy-form");
const proxyName = document.querySelector("#proxy-name");
const proxyKind = document.querySelector("#proxy-kind");
const proxyServer = document.querySelector("#proxy-server");
const proxyServerLabel = document.querySelector("#proxy-server-label");
const proxyServerDescription = document.querySelector("#proxy-server-description");
const proxyRemove = document.querySelector("#proxy-remove");
const proxySave = document.querySelector("#proxy-save");

// The address of a proxy is its URL, and that of an SSH host just the host.
const KINDS = [
    { scheme: "", name: "SSH", example: "me@example.com" },
    { scheme: "socks5", name: "SOCKS5", example: "proxy.example.com:1080", alias: "socks5h" },
    { scheme: "socks4", name: "SOCKS4", example: "proxy.example.com:1080", alias: "socks4a" },
    { scheme: "http", name: "HTTP", example: "proxy.example.com:8080" },
    { scheme: "https", name: "HTTPS", example: "proxy.example.com:443" },
];

// The proxy that the dialog changes, or null while it adds one.
let editedProxy = null;

// The address that the dialog waits to hear about, or null.
let addressBeingSaved = null;

proxyKind.append(...KINDS.map(({ scheme, name }) => new Option(name, scheme)));

function splitAddress(address) {
    const match = address.match(/^(\w+):\/\/(.*?)\/?$/);
    const scheme = match?.[1].toLowerCase();
    const kind = match && KINDS.find(kind => kind.scheme === scheme || kind.alias === scheme);
    return kind ? { kind, server: match[2] } : { kind: KINDS[0], server: address };
}

function createProxyRow(proxy) {
    const row = document.createElement("div");

    const label = document.createElement("span");
    label.className = "item-name";
    label.textContent = proxy.name;

    const { kind, server } = splitAddress(proxy.address);
    const details = document.createElement("span");
    details.className = "description";
    details.textContent = proxy.name === proxy.address ? kind.name : `${kind.name} · ${server}`;
    label.append(details);

    const edit = document.createElement("button");
    edit.className = "link-button";
    edit.textContent = "Edit…";
    edit.setAttribute("aria-label", `Edit ${proxy.name}`);
    edit.addEventListener("click", () => showProxyDialog(proxy));

    row.append(label, edit);
    return row;
}

function renderKind() {
    const kind = KINDS.find(kind => kind.scheme === proxyKind.value);
    proxyServerLabel.textContent = kind.scheme ? "Server" : "Host";
    proxyServer.placeholder = kind.example;
    proxyServer.classList.remove("error");
    proxyServerDescription.textContent = kind.scheme
        ? ""
        : "Uses the SSH keys and settings of this computer. Names from your SSH configuration work too.";
}

function showProxyDialog(proxy = null) {
    editedProxy = proxy;
    addressBeingSaved = null;

    const { kind, server } = splitAddress(proxy?.address ?? "");
    proxyDialogTitle.textContent = proxy ? "Edit proxy" : "Add proxy";
    // A proxy without a name goes by its address.
    proxyName.value = proxy && proxy.name !== proxy.address ? proxy.name : "";
    proxyKind.value = kind.scheme;
    proxyServer.value = server;
    renderKind();

    proxyRemove.hidden = !proxy;
    proxySave.textContent = proxy ? "Save" : "Add";
    proxyDialog.showModal();
    proxyName.focus();
}

addProxy.addEventListener("click", () => showProxyDialog());
document.querySelector("#proxy-close").addEventListener("click", () => proxyDialog.close());
proxyKind.addEventListener("change", renderKind);

proxyServer.addEventListener("input", () => {
    // A whole URL, such as a pasted one, also says what kind of proxy it is.
    const { kind, server } = splitAddress(proxyServer.value.trim());
    if (kind.scheme) {
        proxyKind.value = kind.scheme;
        proxyServer.value = server;
    }
    renderKind();
});

proxyRemove.addEventListener("click", () => {
    ladybird.sendMessage("removeProxy", editedProxy.address);
    proxyDialog.close();
});

proxyForm.addEventListener("submit", event => {
    event.preventDefault();

    const server = proxyServer.value.trim();
    const edited = editedProxy && splitAddress(editedProxy.address);
    if (edited?.kind.scheme === proxyKind.value && edited.server === server) addressBeingSaved = editedProxy.address;
    else addressBeingSaved = proxyKind.value ? `${proxyKind.value}://${server}` : server;

    ladybird.sendMessage("addProxy", {
        name: proxyName.value.trim() || addressBeingSaved,
        address: addressBeingSaved,
    });
});

function didSaveProxy(isValid) {
    if (!proxyDialog.open || addressBeingSaved === null) return;
    const address = addressBeingSaved;
    addressBeingSaved = null;

    if (!isValid) {
        proxyServerDescription.textContent = proxyKind.value
            ? "Enter the address of the server. Servers that need a password aren’t supported."
            : "Enter the name or address of the host.";
        proxyServer.classList.add("error");
        proxyServer.focus();
        return;
    }

    if (editedProxy && editedProxy.address !== address) ladybird.sendMessage("removeProxy", editedProxy.address);
    proxyDialog.close();
}

document.addEventListener("WebUIMessage", event => {
    if (event.detail.name === "loadSettings") {
        if (!Object.hasOwn(event.detail.data, "proxies")) return;
        proxies.replaceChildren(...event.detail.data.proxies.map(createProxyRow));
        proxies.hidden = event.detail.data.proxies.length === 0;
    } else if (event.detail.name === "addProxyResult") {
        didSaveProxy(event.detail.data);
    }
});
