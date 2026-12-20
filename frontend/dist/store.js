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
let currentUserEmail = "";
let currentUserNames = new Set();
let templateCatalog = { official: [], user: [] };
let installedTemplateId = "";
let editingTemplateId = "";
let editingTemplatePublic = false;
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

    const actions = document.createElement("div");
    actions.className = "arcane-store-actions";
    if (installed || monitorConnected) {
        const button = document.createElement("button");
        button.type = "button";
        button.className = "arcane-store-install";
        button.textContent = installed ? "Installed" : "Install";
        button.disabled = installed;
        button.addEventListener("click", async () => {
            if (!monitorConnected || installed) return;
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
        actions.appendChild(button);
    }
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

    let button = null;
    if (installed || monitorConnected) {
        button = document.createElement("button");
        button.type = "button";
        button.className = "arcane-store-install";
        button.textContent = installed ? "Installed" : "Install";
        button.disabled = installed;
        button.addEventListener("click", async (event) => {
            event.stopPropagation();
            if (!monitorConnected || installed) return;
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
    }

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
    if (button) actions.appendChild(button);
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

function applyTemplateId(templateId) {
    const next = templateId == null ? "" : String(templateId);
    if (next === installedTemplateId) return;
    installedTemplateId = next;
    renderTemplateCatalog();
}

function eventPayload(event) {
    if (event && typeof event === "object" && Object.prototype.hasOwnProperty.call(event, "payload")) return event.payload;
    return event;
}

function applyInstalledState(payload) {
    const body = typeof payload === "string" ? (() => { try { return JSON.parse(payload); } catch { return payload; } })() : payload;
    if (typeof body === "string") {
        applyTemplateId(body);
        return;
    }
    if (!body || typeof body !== "object") return;
    const subscriptions = body.subscriptions && typeof body.subscriptions === "object" ? body.subscriptions : body;
    if (subscriptions.blockList !== undefined || subscriptions.bullishList !== undefined || subscriptions.bearishList !== undefined || body.subscriptions) {
        currentKeywordSettings = { ...currentKeywordSettings, subscriptions };
        if (storeCatalog) renderStoreCatalog(storeCatalog);
    }
    if (typeof body.templateId === "string" || body.templateId === null) applyTemplateId(body.templateId);
}

function applyMonitor(connected) {
    const next = connected === true;
    if (next === monitorConnected) return;
    monitorConnected = next;
    if (storeCatalog) renderStoreCatalog(storeCatalog);
    renderTemplateCatalog();
}

invoke("store_monitor").then(applyMonitor).catch(() => {});
window.__TAURI__?.event?.listen?.("store-monitor", (event) => applyMonitor(event.payload));

invoke("store_subscriptions").then(applyInstalledState).catch(() => {});
window.__TAURI__?.event?.listen?.("store-state", (event) => applyInstalledState(eventPayload(event)));
window.__TAURI__?.event?.listen?.("store-template", (event) => applyTemplateId(eventPayload(event)));
setInterval(() => {
    invoke("store_subscriptions")
        .then((payload) => {
            const body = eventPayload(payload);
            if (body && typeof body === "object" && (typeof body.templateId === "string" || body.templateId === null)) {
                applyTemplateId(body.templateId);
            }
        })
        .catch(() => {});
}, 1000);

const PLAN_LABELS = {
    monitor: { name: "Arcane Monitor", kicker: "Monitor" },
    beta: { name: "Arcane Beta", kicker: "Beta access" },
    bundle: { name: "Monitor + Beta", kicker: "Bundle" },
};

function escapeStoreText(value) {
    return String(value ?? "")
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;");
}

function planIsActive(plan) {
    if (plan?.status !== "active") return false;
    if (plan.autoRenew === true) return true;
    if (!plan.endsAt) return true;
    const endsAt = new Date(plan.endsAt).getTime();
    return !Number.isFinite(endsAt) || endsAt > Date.now();
}

function formatPlanDate(date) {
    if (!date) return "Not available";
    const parsed = new Date(date);
    if (Number.isNaN(parsed.getTime())) return "Not available";
    return new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric" }).format(parsed);
}

function renderAccountPlans(user) {
    const section = document.getElementById("arcane-store-account-plans");
    const products = document.getElementById("arcane-store-product-cards");
    const status = document.getElementById("arcane-store-plans-status");
    const list = document.getElementById("arcane-store-user-plans");
    if (!section || !status || !list) return;
    const signedIn = user?.signedIn === true && String(user.id || "").length > 0;
    section.hidden = !signedIn;
    if (products) products.hidden = signedIn;
    if (!signedIn) {
        list.innerHTML = "";
        status.textContent = "";
        return;
    }

    const plans = user.plans && typeof user.plans === "object" ? user.plans : {};
    const betaOpen = user.planEligibility?.betaProgram !== false;
    const cards = Object.entries(PLAN_LABELS).map(([id, labels]) => {
        const plan = plans[id] || {};
        const active = planIsActive(plan);
        return { id, ...labels, plan, active };
    });
    const activePlans = cards.filter((card) => card.active);
    const inactivePlans = cards.filter((card) => !card.active && (betaOpen || (card.id !== "beta" && card.id !== "bundle")));
    const stripeCustomerId = cards.map((card) => card.plan.stripeCustomerId).find(Boolean) || "";
    status.innerHTML = stripeCustomerId
        ? `<button type="button" class="arcane-store-install" data-billing-portal="true">Manage subscription</button>`
        : activePlans.length
          ? ""
          : "No active plans.";

    const activeHtml = activePlans
        .map((card) => {
            const canceled = card.plan.cancelAtPeriodEnd === true;
            return `<article class="arcane-store-plan">
                <p class="arcane-store-plan-status">${canceled ? "Canceled" : "Active"}</p>
                <h4>${escapeStoreText(card.name)}</h4>
                <p>${escapeStoreText(card.kicker)}</p>
                <p>Started ${escapeStoreText(formatPlanDate(card.plan.startsAt))}</p>
                <p>Ends ${escapeStoreText(formatPlanDate(card.plan.endsAt))}</p>
            </article>`;
        })
        .join("");
    const inactiveHtml = inactivePlans
        .map(
            (card) => `<article class="arcane-store-plan">
                <p class="arcane-store-plan-status">Inactive</p>
                <h4>${escapeStoreText(card.name)}</h4>
                <p>${escapeStoreText(card.kicker)}</p>
                <div class="arcane-store-plan-actions">
                    <button type="button" class="arcane-store-install" data-checkout-plan="${card.id}" data-checkout-interval="month">Monthly</button>
                    <button type="button" class="arcane-store-install" data-checkout-plan="${card.id}" data-checkout-interval="year">Yearly</button>
                </div>
            </article>`,
        )
        .join("");
    list.innerHTML = activeHtml + inactiveHtml;
}

document.getElementById("arcane-store-account-plans")?.addEventListener("click", (event) => {
    const portal = event.target.closest("[data-billing-portal]");
    const checkout = event.target.closest("[data-checkout-plan]");
    if (!portal && !checkout) return;
    const button = portal || checkout;
    button.disabled = true;
    const task = portal
        ? invoke("store_billing_portal")
        : invoke("store_checkout", {
              plan: checkout.dataset.checkoutPlan,
              interval: checkout.dataset.checkoutInterval,
          });
    task
        .catch((error) => {
            const status = document.getElementById("arcane-store-plans-status");
            if (status) status.textContent = String(error || "Could not open Stripe.");
        })
        .finally(() => {
            button.disabled = false;
        });
});

invoke("store_account")
    .then((user) => {
        currentUserId = String(user?.id || "");
        const name = String(user?.name || "").trim().toLowerCase();
        const email = String(user?.email || "").trim().toLowerCase();
        currentUserEmail = email;
        currentUserNames = new Set([name, email].filter(Boolean));
        renderAccountPlans(user);
        if (storeCatalog) renderStoreCatalog(storeCatalog);
        renderTemplateCatalog();
    })
    .catch(() => {});

function canDeleteTemplate(item) {
    if (item?.official === true) return currentUserEmail.endsWith("@arcanemonitor.com");
    return ownedStoreItem(item);
}

function canEditTemplate(item) {
    const authorId = String(item?.authorId || "");
    if (currentUserId && authorId && authorId === currentUserId) return true;
    return item?.official === true && currentUserEmail.endsWith("@arcanemonitor.com");
}

function readImageFile(file) {
    return new Promise((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve({ type: file.type, data: String(reader.result || "") });
        reader.onerror = () => reject(new Error("Image could not be read"));
        reader.readAsDataURL(file);
    });
}

function showTemplateDefaultButton(item) {
    const button = document.getElementById("arcane-store-template-default");
    if (!button) return;
    const canSet = item?.official === true && currentUserEmail.endsWith("@arcanemonitor.com") && !item?.default;
    button.hidden = !canSet;
    button.disabled = false;
}

function closeTemplateModal() {
    editingTemplateId = "";
    document.getElementById("arcane-store-template-edit-form")?.reset();
    const modal = document.getElementById("arcane-store-template-modal");
    if (modal) modal.hidden = true;
    const error = document.getElementById("arcane-store-template-edit-error");
    if (error) error.textContent = "";
    const submit = document.getElementById("arcane-store-template-edit-submit");
    if (submit) {
        submit.disabled = false;
        submit.textContent = "Save";
    }
    showTemplateDefaultButton(null);
}

function openTemplateModal(item) {
    editingTemplateId = String(item?.id || "");
    editingTemplatePublic = !String(item?.catalogId || "").trim() && ownedStoreItem(item);
    const publicRow = document.getElementById("arcane-store-template-public-row");
    const publicInput = document.getElementById("arcane-store-template-public");
    if (publicRow) publicRow.hidden = !editingTemplatePublic;
    if (publicInput) publicInput.checked = item?.public === true || item?.official === true;
    const note = publicRow?.querySelector(".arcane-store-note");
    if (note) {
        note.textContent = currentUserEmail.endsWith("@arcanemonitor.com")
            ? "Off: only you can see this template. On: it goes in Official."
            : "Off: only you can see this template. On: everyone in the store can see it.";
    }
    const nameInput = document.getElementById("arcane-store-template-edit-name");
    const descriptionInput = document.getElementById("arcane-store-template-edit-description");
    if (nameInput) nameInput.value = item?.name || "";
    if (descriptionInput) descriptionInput.value = item?.description || "";
    const error = document.getElementById("arcane-store-template-edit-error");
    if (error) error.textContent = "";
    const modal = document.getElementById("arcane-store-template-modal");
    if (modal) modal.hidden = false;
    showTemplateDefaultButton(item);
}

function createTemplateCard(item) {
        const card = document.createElement("article");
        card.className = item.default ? "arcane-store-tile is-default" : "arcane-store-tile";
        const shot = document.createElement("div");
        shot.className = "arcane-store-tile-shot";
        if (item.layoutImage) {
            shot.classList.add("is-zoomable");
            shot.style.backgroundImage = `url("${item.layoutImage}")`;
            shot.setAttribute("role", "button");
            shot.tabIndex = 0;
            shot.addEventListener("click", () => openTemplatePreview(item.layoutImage, item.name));
        }
        const caption = document.createElement("div");
        caption.className = "arcane-store-tile-caption";
        const heading = document.createElement("h4");
        heading.textContent = item.name || "Template";
        const line = document.createElement("p");
        line.textContent = item.default ? `${item.authorName || "Arcane"} · Default` : item.authorName || "Arcane";
        caption.appendChild(heading);
        caption.appendChild(line);
        shot.appendChild(caption);
        const body = document.createElement("div");
        body.className = "arcane-store-tile-body";
        const copy = document.createElement("div");
        copy.className = "arcane-store-copy";
        if (item.description) {
            const detail = document.createElement("p");
            detail.className = "arcane-store-description";
            detail.textContent = item.description;
            copy.appendChild(detail);
        }
        const actions = document.createElement("div");
        actions.className = "arcane-store-actions";
        const installed = installedTemplateId && installedTemplateId === String(item.id || "");
        if (installed || monitorConnected) {
            const install = document.createElement("button");
            install.type = "button";
            install.className = "arcane-store-install";
            install.textContent = installed ? "Installed" : "Install";
            install.disabled = installed;
            install.addEventListener("click", async () => {
                if (!monitorConnected || installed) return;
                install.disabled = true;
                install.textContent = "Installing…";
                try {
                    await invoke("store_install_template", {
                        template: {
                            id: item.id,
                            name: item.name,
                            description: item.description || "",
                            layoutImage: item.layoutImage || "",
                            public: item.public === true,
                            zones: item.zones,
                            preferences: item.preferences || {},
                            viewSettings: item.viewSettings || {},
                        },
                    });
                    installedTemplateId = String(item.id || "");
                    renderTemplateCatalog();
                } catch (error) {
                    window.log?.error("Install template failed:", error);
                    install.textContent = "Install";
                    install.disabled = false;
                }
            });
            actions.appendChild(install);
        }
        if (canEditTemplate(item)) {
            const edit = document.createElement("button");
            edit.type = "button";
            edit.className = "arcane-store-delete";
            edit.textContent = "Edit";
            edit.addEventListener("click", async () => {
                if (!monitorConnected) return;
                edit.disabled = true;
                try {
                    await invoke("store_install_template", {
                        template: {
                            id: item.id,
                            name: item.name,
                            description: item.description || "",
                            layoutImage: item.layoutImage || "",
                            public: item.public === true,
                            zones: item.zones,
                            preferences: item.preferences || {},
                            viewSettings: item.viewSettings || {},
                            edit: true,
                        },
                    });
                    invoke("store_close");
                } catch (error) {
                    window.log?.error("Edit template failed:", error);
                    edit.disabled = false;
                }
            });
            actions.appendChild(edit);
        }
        if (canDeleteTemplate(item)) {
            const remove = document.createElement("button");
            remove.type = "button";
            remove.className = "arcane-store-delete";
            remove.textContent = "Delete";
            remove.addEventListener("click", async () => {
                remove.disabled = true;
                try {
                    await invoke("store_delete_template", { id: String(item.id || "") });
                    await loadStoreTemplates();
                } catch (error) {
                    window.log?.error("Delete template failed:", error);
                    remove.disabled = false;
                }
            });
            actions.appendChild(remove);
        }
        if (item.description) body.appendChild(copy);
        if (actions.childElementCount) body.appendChild(actions);
        card.appendChild(shot);
        card.appendChild(body);
        return card;
}

function defaultRowSizes(count) {
    const total = Number(count) || 0;
    if (total <= 0) return [];
    if (total <= 3) return [total];
    if (total <= 7) return [total - 3, 3];
    if (total % 4 === 0) return Array.from({ length: total / 4 }, () => 4);
    return [total % 4, ...Array.from({ length: Math.floor(total / 4) }, () => 4)];
}

function renderTemplateGroup(container, items, emptyText, featured) {
    if (!container) return;
    container.innerHTML = "";
    const featuredItems = Array.isArray(featured) ? featured.filter(Boolean) : featured ? [featured] : [];
    if (featuredItems.length) {
        let offset = 0;
        defaultRowSizes(featuredItems.length).forEach((size) => {
            const row = document.createElement("div");
            row.className = "arcane-store-featured-row";
            row.dataset.cols = String(size);
            featuredItems.slice(offset, offset + size).forEach((item) => row.appendChild(createTemplateCard(item)));
            container.appendChild(row);
            offset += size;
        });
    }
    if (!items.length) {
        if (featuredItems.length) return;
        const empty = document.createElement("p");
        empty.className = "arcane-store-empty";
        empty.textContent = emptyText;
        container.appendChild(empty);
        return;
    }
    items.forEach((item) => container.appendChild(createTemplateCard(item)));
}

function renderTemplateCatalog() {
    const official = templateCatalog.official || [];
    const featured = official.filter((item) => item.default);
    const featuredIds = new Set(featured.map((item) => String(item.id || "")));
    const rest = featured.length ? official.filter((item) => !featuredIds.has(String(item.id || ""))) : official;
    renderTemplateGroup(document.getElementById("arcane-store-template-official"), rest, "No official templates", featured);
    renderTemplateGroup(document.getElementById("arcane-store-template-user"), templateCatalog.user || [], "No user templates yet");
}

async function loadStoreTemplates() {
    try {
        const result = await invoke("store_templates");
        if (!result?.ok) return;
        templateCatalog = { official: result.official || [], user: result.user || [] };
        renderTemplateCatalog();
    } catch (error) {
        window.log?.error("Open templates failed:", error);
    }
}

document.getElementById("arcane-store-template-cancel")?.addEventListener("click", closeTemplateModal);
document.getElementById("arcane-store-template-close")?.addEventListener("click", closeTemplateModal);
document.getElementById("arcane-store-template-default")?.addEventListener("click", async () => {
    const button = document.getElementById("arcane-store-template-default");
    const error = document.getElementById("arcane-store-template-edit-error");
    if (!editingTemplateId || !button) return;
    button.disabled = true;
    if (error) error.textContent = "";
    try {
        const result = await invoke("store_set_default_template", { id: editingTemplateId });
        if (!result?.ok) throw new Error(result?.error || "Could not set default");
        button.hidden = true;
        await loadStoreTemplates();
    } catch (err) {
        if (error) error.textContent = err?.message || "Could not set default";
        button.disabled = false;
    }
});

document.getElementById("arcane-store-template-edit-form")?.addEventListener("submit", async (event) => {
    event.preventDefault();
    const error = document.getElementById("arcane-store-template-edit-error");
    const submit = document.getElementById("arcane-store-template-edit-submit");
    const name = document.getElementById("arcane-store-template-edit-name")?.value.trim() || "";
    const description = document.getElementById("arcane-store-template-edit-description")?.value.trim() || "";
    const layoutFile = document.getElementById("arcane-store-template-edit-layout")?.files?.[0];
    if (submit) {
        submit.disabled = true;
        submit.textContent = "Saving…";
    }
    if (error) error.textContent = "";
    try {
        const payload = { id: editingTemplateId, name, description };
        if (editingTemplatePublic) payload.public = document.getElementById("arcane-store-template-public")?.checked === true;
        if (layoutFile) payload.layoutImage = await readImageFile(layoutFile);
        const result = await invoke("store_publish_template", { payload });
        if (!result?.ok) throw new Error(result?.error || "Could not save");
        closeTemplateModal();
        await loadStoreTemplates();
    } catch (err) {
        if (error) error.textContent = err?.message || String(err) || "Could not save";
        if (submit) {
            submit.disabled = false;
            submit.textContent = "Save";
        }
    }
});

function openTemplatePreview(src, name) {
    const image = document.getElementById("arcane-store-preview-image");
    const modal = document.getElementById("arcane-store-preview-modal");
    if (!src || !image || !modal) return;
    image.src = src;
    image.alt = name || "Template";
    modal.hidden = false;
}

function closeTemplatePreview() {
    const modal = document.getElementById("arcane-store-preview-modal");
    const image = document.getElementById("arcane-store-preview-image");
    if (modal) modal.hidden = true;
    if (image) {
        image.removeAttribute("src");
        image.alt = "";
    }
}

document.getElementById("arcane-store-preview-close")?.addEventListener("click", closeTemplatePreview);
document.getElementById("arcane-store-preview-modal")?.addEventListener("click", (event) => {
    if (event.target === event.currentTarget) closeTemplatePreview();
});

function showStoreCategory(category) {
    const page = category === "news" || category === "templates" ? category : "home";
    document.querySelectorAll("[data-store-category]").forEach((item) => {
        item.classList.toggle("is-active", item.dataset.storeCategory === page);
    });
    const home = document.getElementById("arcane-store-home");
    const news = document.getElementById("arcane-store-news");
    const templates = document.getElementById("arcane-store-templates");
    if (home) home.hidden = page !== "home";
    if (news) news.hidden = page !== "news";
    if (templates) templates.hidden = page !== "templates";
}

document.querySelectorAll("[data-store-url]").forEach((button) => {
    button.addEventListener("click", () => {
        const url = button.dataset.storeUrl;
        if (!url) return;
        invoke("store_open_site", { url }).catch((error) => {
            window.log?.error("Open site failed:", error);
        });
    });
});

document.querySelectorAll("[data-store-category]").forEach((button) => {
    button.addEventListener("click", () => showStoreCategory(button.dataset.storeCategory));
});

document.getElementById("arcane-store-title")?.addEventListener("mousedown", (event) => {
    if (event.button !== 0) return;
    const drag = window.__TAURI__?.window?.getCurrentWindow?.().startDragging?.();
    if (drag?.catch) drag.catch(() => {});
});

showStoreCategory(new URLSearchParams(window.location.search).get("category"));
window.__TAURI__?.event?.listen?.("store-category", (event) => showStoreCategory(event.payload));

loadStoreCatalog();
loadStoreTemplates();
window.__TAURI__?.event?.listen?.("store-templates", () => {
    loadStoreTemplates();
});
