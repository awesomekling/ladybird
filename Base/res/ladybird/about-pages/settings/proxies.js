const defaultProxy = document.querySelector("#default-proxy");
const proxies = document.querySelector("#proxies");
const proxiesDescription = document.querySelector("#proxies-description");
const addProxy = document.querySelector("#add-proxy");
const proxyDialog = document.querySelector("#proxy-dialog");
const proxyDialogTitle = document.querySelector("#proxy-dialog-title");
const proxyForm = document.querySelector("#proxy-form");
const proxyName = document.querySelector("#proxy-name");
const proxyKind = document.querySelector("#proxy-kind");
const proxyServer = document.querySelector("#proxy-server");
const proxyServerLabel = document.querySelector("#proxy-server-label");
const proxyServerDescription = document.querySelector("#proxy-server-description");
const proxyIncludesLocalhost = document.querySelector("#proxy-includes-localhost");
const proxyRemove = document.querySelector("#proxy-remove");
const proxySave = document.querySelector("#proxy-save");

const DIRECT = "direct://";

// The address of a proxy is its URL, and that of an SSH host just the host.
const KINDS = [
    { scheme: "", name: "SSH", example: "me@example.com" },
    { scheme: "socks5", name: "SOCKS5", example: "proxy.example.com:1080", alias: "socks5h" },
    { scheme: "socks4", name: "SOCKS4", example: "proxy.example.com:1080", alias: "socks4a" },
    { scheme: "http", name: "HTTP", example: "proxy.example.com:8080" },
    { scheme: "https", name: "HTTPS", example: "proxy.example.com:443" },
];

let settings = {};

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

// Without a choice, the proxy is that of the environment, if it has one.
function renderDefaultProxy() {
    const choices = [{ name: "No proxy", address: DIRECT }, ...settings.proxies];
    if (settings.environmentHasProxy) choices.unshift({ name: "From environment variables", address: "" });
    defaultProxy.replaceChildren(...choices.map(({ name, address }) => new Option(name, address)));
    defaultProxy.value = settings.defaultProxy ?? (settings.environmentHasProxy ? "" : DIRECT);
}

defaultProxy.addEventListener("change", () => ladybird.sendMessage("setDefaultProxy", defaultProxy.value));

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
    proxyIncludesLocalhost.checked = proxy?.includesLocalhost ?? false;
    renderKind();

    proxyRemove.hidden = !proxy;
    renderRemoveButton();
    proxySave.textContent = proxy ? "Save" : "Add";
    proxyDialog.showModal();
    proxyName.focus();
}

function renderRemoveButton() {
    // Without its default proxy, everything would go out directly at once.
    proxyRemove.disabled = Boolean(editedProxy) && editedProxy.address === settings.defaultProxy;
    proxyRemove.title = proxyRemove.disabled ? "Choose another default proxy before you remove this one" : "";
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

    if (addressBeingSaved !== editedProxy?.address) {
        const other = settings.proxies.find(proxy => proxy.address === addressBeingSaved);
        if (other) {
            showServerError(`You already have this proxy, as “${other.name}”.`);
            return;
        }
        if (proxyKind.value && !/:\d+$/.test(server)) {
            showServerError("Add the port of the server, such as “:8080”.");
            return;
        }
    }

    ladybird.sendMessage("addProxy", {
        name: proxyName.value.trim() || addressBeingSaved,
        address: addressBeingSaved,
        includesLocalhost: proxyIncludesLocalhost.checked,
    });
});

function showServerError(message) {
    proxyServerDescription.textContent = message;
    proxyServer.classList.add("error");
    proxyServer.focus();
}

function didSaveProxy({ address, isValid }) {
    if (!proxyDialog.open || address !== addressBeingSaved) return;
    addressBeingSaved = null;

    if (!isValid) {
        showServerError(
            proxyKind.value
                ? "Enter the address of the server. Servers that need a password aren’t supported."
                : "Enter the name or address of the host."
        );
        return;
    }

    if (editedProxy && editedProxy.address !== address) {
        if (settings.defaultProxy === editedProxy.address) ladybird.sendMessage("setDefaultProxy", address);
        ladybird.sendMessage("removeProxy", editedProxy.address);
    }
    proxyDialog.close();
}

document.addEventListener("WebUIMessage", event => {
    if (event.detail.name === "loadSettings") {
        const changed = event.detail.data;
        if (!["proxies", "defaultProxy", "environmentHasProxy"].some(key => Object.hasOwn(changed, key))) return;
        settings = { ...settings, ...changed };
        renderDefaultProxy();
        renderRemoveButton();
        proxies.replaceChildren(...settings.proxies.map(createProxyRow));
        proxies.hidden = settings.proxies.length === 0;
        // The button in the address bar shows once there is something to choose.
        proxiesDescription.textContent = proxies.hidden
            ? "Browse through another computer with SSH, or through a proxy server."
            : "To use one in a single tab, click the globe in the address bar.";
    } else if (event.detail.name === "addProxyResult") {
        didSaveProxy(event.detail.data);
    }
});
