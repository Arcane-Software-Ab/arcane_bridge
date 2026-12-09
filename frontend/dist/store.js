const NEWS_LIST_TYPES = {
    blockList: "Block",
    bullishList: "Bullish",
    bearishList: "Bearish",
};

let currentKeywordSettings = {
    blockList: [],
    bullishList: [],
    bearishList: [],
    subscriptions: { blockList: null, bullishList: null, bearishList: null },
};
let storeCatalog = null;
let monitorConnected = false;
let currentUserId = "";
let currentUserNames = new Set();
const expandedSetIds = new Set();

function listsByIdFromCatalog(catalog) {
    const lists = [...(catalog?.official?.lists || []), ...(catalog?.user?.lists || [])];
    return new Map(lists.filter((list) => list?.id).map((list) => [String(list.id), list]));
}

function subscriptionFor(listType) {
    return currentKeywordSettings.subscriptions?.[listType] || null;
}

function ownedStoreItem(item) {
    const authorId = String(item?.authorId || "");
    if (currentUserId && authorId && authorId === currentUserId) return true;
    const authorName = String(item?.authorName || "").trim().toLowerCase();
    return Boolean(authorName) && authorName !== "arcane" && currentUserNames.has(authorName);
}

function invoke(command, args) {
    return window.__TAURI__.core.invoke(command, args);
}

function deleteStoreItem(kind, id) {
    return invoke("store_delete", { kind, id }).then(() => {
        loadStoreCatalog();
        return { ok: true };
    });
}

function appendStoreCard(container, { title, meta, description, accentClass, installed, onInstall, onDelete }) {
    const card = document.createElement("article");
    card.className = `arcane-store-card ${accentClass}`;
    const copy = document.createElement("div");
    copy.className = "arcane-store-copy";
    const heading = document.createElement("h4");
    heading.textContent = title;
    const line = document.createElement("p");
    line.textContent = meta;
    copy.appendChild(heading);
    copy.appendChild(line);
    if (description) {
        const detail = document.createElement("p");
        detail.className = "arcane-store-description";
        detail.textContent = description;
        copy.appendChild(detail);
    }

    const button = document.createElement("button");
    button.type = "button";
    button.className = "arcane-store-install";
    button.textContent = installed ? "Installed" : "Install";
    button.disabled = installed || !monitorConnected;
    if (!monitorConnected) button.title = "Arcane Monitor is not connected";
    button.addEventListener("click", async () => {
        if (!monitorConnected) return;
        button.disabled = true;
        button.textContent = "Installing…";
        try {
            await onInstall();
        } catch (error) {
            window.log?.error("Install store item failed:", error);
            button.disabled = false;
            button.textContent = "Install";
        }
    });

    const actions = document.createElement("div");
    actions.className = "arcane-store-actions";
    actions.appendChild(button);
    if (onDelete) {
        const remove = document.createElement("button");
        remove.type = "button";
        remove.className = "arcane-store-delete";
        remove.textContent = "Delete";
        remove.disabled = !monitorConnected;
        if (!monitorConnected) remove.title = "Arcane Monitor is not connected";
        remove.addEventListener("click", async (event) => {
            event.stopPropagation();
            if (!monitorConnected) return;
            remove.disabled = true;
            try {
                const result = await onDelete();
                if (!result?.ok) throw new Error(result?.error || "Could not delete");
            } catch (error) {
                window.log?.error("Delete store item failed:", error);
                remove.disabled = false;
            }
        });
        actions.appendChild(remove);
    }

    card.appendChild(copy);
    card.appendChild(actions);
    container.appendChild(card);
}

function setMembers(set, listsById) {
    return (set.lists || []).map((ref) => listsById.get(String(ref.id))).filter((list) => list && NEWS_LIST_TYPES[list.listType]);
}

function appendSetCard(container, set, listsById) {
    const members = setMembers(set, listsById);
    if (!members.length) return;
    const setId = String(set.id);
    const installed = members.every((list) => {
        const sub = subscriptionFor(list.listType);
        return sub?.id === String(list.id) && sub?.setId === setId;
    });

    const card = document.createElement("article");
    card.className = "arcane-store-card arcane-store-card--set";
    const open = expandedSetIds.has(setId);
    if (open) card.classList.add("is-open");

    const head = document.createElement("div");
    head.className = "arcane-store-set-head";

    const toggle = document.createElement("button");
    toggle.type = "button";
    toggle.className = "arcane-store-set-toggle";
    toggle.setAttribute("aria-expanded", open ? "true" : "false");

    const chevron = document.createElement("span");
    chevron.className = "arcane-store-chevron";
    chevron.textContent = "›";
    chevron.setAttribute("aria-hidden", "true");

    const copy = document.createElement("div");
    copy.className = "arcane-store-copy";
    const heading = document.createElement("h4");
    heading.textContent = set.name || "Set";
    const line = document.createElement("p");
    line.textContent = `Set · ${members.length} lists · ${set.authorName || "Arcane"}`;
    copy.appendChild(heading);
    copy.appendChild(line);
    if (set.description) {
        const detail = document.createElement("p");
        detail.className = "arcane-store-description";
        detail.textContent = set.description;
        copy.appendChild(detail);
    }
    toggle.appendChild(chevron);
    toggle.appendChild(copy);

    const button = document.createElement("button");
    button.type = "button";
    button.className = "arcane-store-install";
    button.textContent = installed ? "Installed" : "Install";
    button.disabled = installed || !monitorConnected;
    if (!monitorConnected) button.title = "Arcane Monitor is not connected";
    button.addEventListener("click", async (event) => {
        event.stopPropagation();
        if (!monitorConnected) return;
        button.disabled = true;
        button.textContent = "Installing…";
        try {
            await installLists(
                members.map((list) => ({
                    listType: list.listType,
                    keywords: list.keywords,
                    subscription: { id: list.id, setId: set.id },
                })),
            );
        } catch (error) {
            window.log?.error("Install store item failed:", error);
            button.disabled = false;
            button.textContent = "Install";
        }
    });

    const membersEl = document.createElement("div");
    membersEl.className = "arcane-store-set-members";
    membersEl.hidden = !open;
    members.forEach((list) => {
        const sub = subscriptionFor(list.listType);
        appendStoreCard(membersEl, {
            title: list.name || NEWS_LIST_TYPES[list.listType],
            meta: `${NEWS_LIST_TYPES[list.listType]} · ${list.keywords.length} keywords · ${list.authorName || "Arcane"}`,
            description: list.description || "",
            accentClass: `arcane-store-card--${list.listType}`,
            installed: sub?.id === String(list.id),
            onInstall: () =>
                installLists([
                    {
                        listType: list.listType,
                        keywords: list.keywords,
                        subscription: { id: list.id, setId: null },
                    },
                ]),
            onDelete: ownedStoreItem(list) ? () => deleteStoreItem("list", list.id) : null,
        });
    });

    toggle.addEventListener("click", () => {
        const next = !expandedSetIds.has(setId);
        if (next) expandedSetIds.add(setId);
        else expandedSetIds.delete(setId);
        card.classList.toggle("is-open", next);
        membersEl.hidden = !next;
        toggle.setAttribute("aria-expanded", next ? "true" : "false");
    });

    const actions = document.createElement("div");
    actions.className = "arcane-store-actions";
    actions.appendChild(button);
    if (ownedStoreItem(set)) {
        const remove = document.createElement("button");
        remove.type = "button";
        remove.className = "arcane-store-delete";
        remove.textContent = "Delete";
        remove.disabled = !monitorConnected;
        if (!monitorConnected) remove.title = "Arcane Monitor is not connected";
        remove.addEventListener("click", async (event) => {
            event.stopPropagation();
            if (!monitorConnected) return;
            remove.disabled = true;
            try {
                const result = await deleteStoreItem("set", set.id);
                if (!result?.ok) throw new Error(result?.error || "Could not delete");
            } catch (error) {
                window.log?.error("Delete store item failed:", error);
                remove.disabled = false;
            }
        });
        actions.appendChild(remove);
    }

    head.appendChild(toggle);
    head.appendChild(actions);
    card.appendChild(head);
    card.appendChild(membersEl);
    container.appendChild(card);
}

function renderStoreSets(container, sets, listsById) {
    if (!container) return;
    container.innerHTML = "";
    sets.forEach((set) => appendSetCard(container, set, listsById));
}

function renderStoreCards(container, items) {
    if (!container) return;
    container.innerHTML = "";
    items.forEach((item) => {
        if (!NEWS_LIST_TYPES[item.listType] || !Array.isArray(item.keywords)) return;
        const sub = subscriptionFor(item.listType);
        appendStoreCard(container, {
            title: item.name || NEWS_LIST_TYPES[item.listType],
            meta: `${NEWS_LIST_TYPES[item.listType]} · ${item.keywords.length} keywords · ${item.authorName || "User"}`,
            description: item.description || "",
            accentClass: `arcane-store-card--${item.listType}`,
            installed: sub?.id === String(item.id),
            onInstall: () =>
                installLists([
                    {
                        listType: item.listType,
                        keywords: item.keywords,
                        subscription: { id: item.id, setId: null },
                    },
                ]),
            onDelete: ownedStoreItem(item) ? () => deleteStoreItem("list", item.id) : null,
        });
    });
}

function renderStoreGroup(setsEl, listsEl, group, emptyText) {
    const sets = group?.sets || [];
    const lists = group?.lists || [];
    const listsById = listsByIdFromCatalog(storeCatalog);
    const memberIds = new Set(sets.flatMap((set) => (set.lists || []).map((ref) => String(ref.id))));
    const standalone = lists.filter((list) => !memberIds.has(String(list.id)));
    renderStoreSets(setsEl, sets, listsById);
    renderStoreCards(listsEl, standalone);
    if (!sets.length && !standalone.length && listsEl) {
        const empty = document.createElement("p");
        empty.className = "arcane-store-empty";
        empty.textContent = emptyText;
        listsEl.appendChild(empty);
    }
}

function renderStoreCatalog(catalog) {
    storeCatalog = catalog;
    renderStoreGroup(
        document.getElementById("arcane-store-official-sets"),
        document.getElementById("arcane-store-official"),
        catalog?.official,
        "No official lists",
    );
    renderStoreGroup(
        document.getElementById("arcane-store-user-sets"),
        document.getElementById("arcane-store-user"),
        catalog?.user,
        "No user lists yet",
    );
}

async function loadStoreCatalog() {
    const status = document.getElementById("arcane-store-status");
    if (status) status.textContent = "Loading…";
    try {
        const result = await invoke("store_catalog");
        if (!result?.ok) {
            if (status) status.textContent = result?.error || "Could not reach the store";
            return;
        }
        if (status) status.textContent = "";
        renderStoreCatalog({
            official: result.official || { sets: [], lists: [] },
            user: result.user || { sets: [], lists: [] },
        });
    } catch (error) {
        window.log?.error("Open store failed:", error);
        if (status) status.textContent = "Could not reach the store";
    }
}

function installLists(lists) {
    return invoke("store_install", { lists }).then(() => {
        const next = { ...(currentKeywordSettings.subscriptions || {}) };
        for (const item of lists) {
            if (!item?.listType) continue;
            next[item.listType] = item.subscription || null;
        }
        currentKeywordSettings = { ...currentKeywordSettings, subscriptions: next };
        if (storeCatalog) renderStoreCatalog(storeCatalog);
    });
}

document.getElementById("close-arcane-store")?.addEventListener("click", () => {
    invoke("store_close");
});

function applyInstalledState(subscriptions) {
    if (!subscriptions || typeof subscriptions !== "object") return;
    currentKeywordSettings = { ...currentKeywordSettings, subscriptions };
    if (storeCatalog) renderStoreCatalog(storeCatalog);
}

function applyMonitor(connected) {
    const next = connected === true;
    if (next === monitorConnected) return;
    monitorConnected = next;
    if (storeCatalog) renderStoreCatalog(storeCatalog);
}

invoke("store_monitor").then(applyMonitor).catch(() => {});
window.__TAURI__?.event?.listen?.("store-monitor", (event) => applyMonitor(event.payload));

invoke("store_subscriptions").then(applyInstalledState).catch(() => {});
window.__TAURI__?.event?.listen?.("store-state", (event) => applyInstalledState(event.payload));

invoke("store_account")
    .then((user) => {
        currentUserId = String(user?.id || "");
        const name = String(user?.name || "").trim().toLowerCase();
        const email = String(user?.email || "").trim().toLowerCase();
        currentUserNames = new Set([name, email].filter(Boolean));
        if (storeCatalog) renderStoreCatalog(storeCatalog);
    })
    .catch(() => {});

loadStoreCatalog();
