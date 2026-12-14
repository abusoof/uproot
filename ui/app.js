import { icon } from "./icons.js";
import { formatDate, formatSize, isolate, language, languages, setLanguage, t } from "./i18n.js";

// The interface is a path of four steps, with one decision on each:
//
//   1 choose a program → 2 choose how → 3 review the leftovers → 4 result
//
// Backups and settings open above the current step and leave it as it is.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const appWindow = window.__TAURI__.window.getCurrentWindow();

const $ = (id) => document.getElementById(id);

const state = {
  programs: [],
  loading: true,
  info: null,
  settings: null,
  step: 1,
  /** The program chosen in step 1. */
  program: null,
  mode: "deep",
  list: "all",
  sort: "name",
  query: "",
  /** `backups`, `settings` or null. */
  overlay: null,
  /** While something runs, the user cannot leave the step. */
  locked: false,
};

// ---------------------------------------------------------------- elements

/** Creates an element. Text is always inserted as text, never as markup. */
function h(tag, props = {}, ...children) {
  const element = document.createElement(tag);
  for (const [key, value] of Object.entries(props ?? {})) {
    if (value === undefined || value === null || value === false) continue;
    if (key.startsWith("on")) element.addEventListener(key.slice(2), value);
    else if (key === "class") element.className = value;
    else if (key in element && typeof value !== "string") element[key] = value;
    else element.setAttribute(key, value === true ? "" : value);
  }
  element.append(...children.flat(Infinity).filter((c) => c !== null && c !== undefined && c !== false));
  return element;
}

const button = (label, onclick, { kind = "", symbol, disabled } = {}) =>
  h("button", { class: `button ${kind}`, onclick, disabled }, symbol && icon(symbol), label);

const iconButton = (symbol, label, onclick) =>
  h("button", { class: "icon-button", title: label, "aria-label": label, onclick }, icon(symbol));

function setIconButton(id, symbol, label) {
  const element = $(id);
  element.replaceChildren(icon(symbol));
  element.title = label;
  element.setAttribute("aria-label", label);
}

const note = (text, kind = "", action = null) =>
  h("div", { class: `note ${kind}` }, icon(kind === "warn" ? "warning" : "info"), h("p", {}, text), action);

const heading = (title, text) =>
  h("header", { class: "heading" }, h("h1", {}, title), text && h("p", { class: "muted" }, text));

const ordinal = (n) => h("span", { class: "ordinal" }, String(n));

const spinnerPage = (text) =>
  h("div", { class: "center" }, h("div", { class: "spinner" }), text && h("p", { class: "muted" }, text));

const message = (symbol, title, text, buttons = [], kind = "") =>
  h(
    "div",
    { class: "center" },
    h("div", { class: `medal ${kind}` }, icon(symbol)),
    h("h1", {}, title),
    text && h("p", { class: "muted" }, text),
    buttons.length > 0 && h("div", { class: "buttons" }, buttons),
  );

function toast(text, bad = false) {
  const element = h("div", { class: `toast ${bad ? "bad" : ""}` }, text);
  $("toasts").append(element);
  setTimeout(() => element.remove(), bad ? 8000 : 4000);
}

function showError(error) {
  const text = String(error);
  toast(text === "busy" ? t("busy") : `${t("error")}: ${isolate(text)}`, true);
}

/** Asks a question. Resolves to `true` only for the confirming button. */
function ask({ title, text, confirm }) {
  const dialog = $("dialog");
  return new Promise((resolve) => {
    const answer = (value) => {
      dialog.close();
      resolve(value);
    };
    dialog.replaceChildren(
      h("h2", {}, title),
      h("p", { class: "muted" }, text),
      h(
        "div",
        { class: "buttons" },
        button(t("cancel"), () => answer(false)),
        button(confirm, () => answer(true), { kind: "primary" }),
      ),
    );
    dialog.oncancel = (event) => {
      event.preventDefault();
      answer(false);
    };
    dialog.showModal();
  });
}

// ------------------------------------------------------------------- icons

const iconCache = new Map();
const iconObserver = new IntersectionObserver(
  (entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      iconObserver.unobserve(entry.target);
      fillIcon(entry.target);
    }
  },
  { rootMargin: "200px" },
);

async function fillIcon(element) {
  const { id } = element.dataset;
  if (!iconCache.has(id)) iconCache.set(id, invoke("icon", { id }).catch(() => null));
  const source = await iconCache.get(id);
  if (source) element.replaceChildren(h("img", { src: source, alt: "", draggable: false }));
}

const fallbackIcon = { desktop: "monitor", store: "store", unregistered: "ghost" };

function programIcon(program, large = false) {
  const element = h(
    "div",
    { class: `app-icon ${large ? "large" : ""}`, "data-id": program.id },
    icon(fallbackIcon[program.kind]),
  );
  iconObserver.observe(element);
  return element;
}

// ------------------------------------------------------- 1 choose a program

const lists = {
  all: (p) => !p.hidden,
  desktop: (p) => !p.hidden && p.kind === "desktop",
  store: (p) => !p.hidden && p.kind === "store",
  broken: (p) => p.broken,
  unregistered: (p) => p.kind === "unregistered",
  hidden: (p) => p.hidden && p.kind !== "unregistered",
};

const hints = { broken: "hintBroken", unregistered: "hintUnregistered", hidden: "hintHidden" };

const sorts = {
  // The engine already sorts by name.
  name: null,
  largest: (a, b) => (b.sizeBytes ?? 0) - (a.sizeBytes ?? 0),
  recent: (a, b) => b.installDate.localeCompare(a.installDate),
};

function visiblePrograms(everywhere = false) {
  const words = state.query.toLowerCase().split(/\s+/).filter(Boolean);
  const programs = state.programs.filter((p) => {
    const text = `${p.name} ${p.publisher}`.toLowerCase();
    return (everywhere || lists[state.list](p)) && words.every((word) => text.includes(word));
  });
  return sorts[state.sort] ? programs.sort(sorts[state.sort]) : programs;
}

function badges(program) {
  const badge = (key, kind = "") => h("span", { class: `badge ${kind}` }, t(key));
  return [
    program.broken && badge("badgeBroken", "warn"),
    program.guard === "blocked" && badge("badgeSystem"),
    program.kind === "unregistered" && badge("badgeUnregistered"),
    program.kind === "store" && program.guard !== "blocked" && badge("badgeStore"),
    program.kind === "desktop" && program.hidden && badge("badgeHidden"),
  ];
}

const about = (program) =>
  program.kind === "unregistered"
    ? program.installLocation
    : [program.publisher, program.version].filter(Boolean).join(" · ");

const programRow = (program, index) =>
  h(
    "button",
    { class: "row", onclick: () => choose(program) },
    ordinal(index + 1),
    programIcon(program),
    h(
      "div",
      { class: "grow" },
      h("div", { class: "title" }, h("bdi", { class: "name" }, program.name), badges(program)),
      h("div", { class: "sub" }, h("bdi", {}, about(program) || " ")),
    ),
    state.sort === "recent" && h("div", { class: "cell" }, formatDate(program.installDate)),
    h("div", { class: "cell" }, program.sizeBytes ? formatSize(program.sizeBytes) : ""),
    icon("chevron", "flip"),
  );

/** Nothing is installed under this name, but something may be left of it. */
const notInstalled = () =>
  message("search", t("notInstalled", { name: isolate(state.query) }), t("notInstalledHint"), [
    button(t("findLeftovers"), () => searchRemoved(state.query), { kind: "primary", symbol: "search" }),
  ]);

function drawPrograms() {
  let programs = visiblePrograms();
  let hint = hints[state.list];
  if (programs.length === 0 && state.query) {
    // The user looks for a program and need not know which list it is in.
    programs = visiblePrograms(true);
    hint = programs.length > 0 && "hintOtherLists";
  }
  const empty = state.query
    ? notInstalled()
    : message("check", t("listEmpty"), t("listEmptyHint"), [], "good");
  $("results").replaceChildren(
    ...[
      hint && h("p", { class: "muted hint" }, t(hint)),
      programs.length > 0 ? h("div", { class: "list" }, programs.map(programRow)) : empty,
    ].filter(Boolean),
  );
}

function chooseStep() {
  if (state.loading) return show(spinnerPage(t("loading")));
  const chips = Object.keys(lists)
    .map((name) => [name, state.programs.filter(lists[name]).length])
    .filter(([name, n]) => n > 0 || name === state.list)
    .map(([name, n]) =>
      h(
        "button",
        {
          class: "chip",
          "aria-pressed": String(name === state.list),
          onclick: (event) => {
            state.list = name;
            for (const chip of event.currentTarget.parentElement.children)
              chip.setAttribute("aria-pressed", String(chip === event.currentTarget));
            drawPrograms();
          },
        },
        t(name),
        h("span", {}, String(n)),
      ),
    );
  const search = h("input", {
    id: "search",
    type: "search",
    autocomplete: "off",
    spellcheck: "false",
    placeholder: t("search"),
    "aria-label": t("search"),
    oninput: () => {
      state.query = search.value.trim();
      drawPrograms();
    },
  });
  search.value = state.query;
  const sort = h(
    "select",
    {
      "aria-label": t("sort"),
      onchange: () => {
        state.sort = sort.value;
        drawPrograms();
      },
    },
    Object.keys(sorts).map((name) =>
      h("option", { value: name, selected: name === state.sort }, t(`sort_${name}`)),
    ),
  );
  show([
    heading(t("chooseTitle"), t("chooseText")),
    h("div", { class: "search" }, icon("search"), search, iconButton("refresh", t("refresh"), load)),
    h("div", { class: "filters" }, h("div", { class: "chips" }, chips), sort),
    h("div", { id: "results" }),
  ]);
  drawPrograms();
}

/** Looks for what a program left that was uninstalled some time ago. */
async function searchRemoved(name) {
  const program = { id: "", name, kind: "unregistered" };
  state.step = 3;
  setLocked(true);
  show(spinnerPage(t("searchingFor", { name: isolate(name) })));
  try {
    const known = await invoke("begin_removed", { name });
    const leftovers = known && (await invoke("scan"));
    setLocked(false);
    if (known) return reviewStep(program, leftovers, false, true);
    goTo(1);
    toast(t("nameUnsuitable"), true);
  } catch (error) {
    setLocked(false);
    showError(error);
    goTo(1);
  }
}

function choose(program) {
  state.program = program;
  state.mode = program.kind === "unregistered" ? "eradicate" : "deep";
  goTo(2);
}

// ------------------------------------------------------------- 2 choose how

const modes = { standard: "shield", deep: "layers", eradicate: "flame" };

function programCard(program) {
  const facts = h("div", { class: "facts" });
  const fill = () =>
    facts.replaceChildren(
      ...[
        program.publisher,
        program.version,
        program.sizeBytes && formatSize(program.sizeBytes),
        formatDate(program.installDate),
      ]
        .filter(Boolean)
        .map((text) => h("bdi", {}, text)),
    );
  fill();
  if (!program.sizeBytes && program.installLocation) {
    invoke("measure", { id: program.id }).then((bytes) => {
      program.sizeBytes = bytes;
      fill();
    }, () => {});
  }
  return h(
    "div",
    { class: "program" },
    programIcon(program, true),
    h(
      "div",
      { class: "grow" },
      h("div", { class: "title" }, h("h2", {}, h("bdi", {}, program.name)), badges(program)),
      facts,
    ),
    program.installLocation &&
      iconButton("folder", t("openFolder"), () =>
        invoke("open_location", { id: program.id }).catch(showError),
      ),
  );
}

function warningFor(program) {
  if (program.guard === "blocked") return note(t("blocked"));
  if (program.kind === "unregistered") return note(t("unregisteredNote"), "warn");
  if (program.broken) return note(t("brokenNote"));
  if (program.guard !== "caution") return null;
  const part = ["systemComponent", "childComponent"].includes(program.hidden);
  const text = { runtime: "cautionRuntime", driver: "cautionDriver" }[program.role];
  return note(t(text ?? (part ? "cautionPart" : "caution")), "warn");
}

/** Warns of what would annoy the user later: open windows and own files. */
async function drawChecks(program, stillOpen = false) {
  const found = await invoke("check", { id: program.id }).catch(() => null);
  const place = $("checks");
  if (!found || !place || state.program !== program) return;
  const name = isolate(program.name);
  const close = button(t("closeIt"), async () => {
    close.disabled = true;
    const ended = await invoke("close_program", { id: program.id }).catch(() => false);
    drawChecks(program, !ended);
  });
  const look = button(t("showThem"), () =>
    invoke("show_personal", { id: program.id }).catch(showError),
  );
  place.replaceChildren(
    ...[
      found.personal && note(t("personalNote", { path: isolate(found.personal) }), "warn", look),
      found.running &&
        (stillOpen ? note(t("stillOpenNote", { name }), "warn") : note(t("openNote", { name }), "warn", close)),
    ].filter(Boolean),
  );
}

function methodStep() {
  const { program } = state;
  const back = button(t("back"), () => goTo(1));
  if (program.guard === "blocked") {
    return show([heading(t("methodTitle")), programCard(program), warningFor(program)], [
      back,
      h("span", { class: "label" }),
    ]);
  }
  const available = Object.keys(modes).filter((m) => m === "eradicate" || program.kind !== "unregistered");
  const advice = h("p", { class: "muted advice" });
  const start = button(t("start"), () => runRemoval(program, state.mode), { kind: "primary" });
  const update = () => {
    const force = state.mode === "eradicate";
    advice.textContent = t(force ? "adviceForce" : program.broken ? "adviceBroken" : "adviceNormal");
    start.classList.toggle("danger", force);
    start.replaceChildren(icon(modes[state.mode]), t(force ? "startForce" : "start"));
  };
  const options = available.map((mode, i) =>
    h(
      "label",
      { class: `row option ${mode}` },
      h("input", {
        type: "radio",
        name: "mode",
        class: "radio",
        checked: mode === state.mode,
        onchange: () => {
          state.mode = mode;
          update();
        },
      }),
      available.length > 1 && ordinal(i + 1),
      icon(modes[mode]),
      h(
        "div",
        { class: "grow" },
        h(
          "div",
          { class: "title" },
          h("strong", {}, t(mode)),
          mode === "deep" && h("span", { class: "badge accent" }, t("recommended")),
        ),
        h("div", { class: "muted" }, t(`${mode}Text`)),
      ),
    ),
  );
  show(
    [
      heading(t("methodTitle")),
      programCard(program),
      warningFor(program),
      h("div", { id: "checks" }),
      h("div", { class: "list options" }, options),
      h("h2", { class: "label-above" }, t("protection")),
      h(
        "div",
        { class: "list" },
        settingRow("restorePoint", "restorePointText", toggle("restorePoint")),
        settingRow("keepBackups", "keepBackupsText", toggle("keepBackups")),
      ),
    ],
    [back, advice, start],
  );
  update();
  drawChecks(program);
}

async function runRemoval(program, mode) {
  const name = isolate(program.name);
  const phases = [
    state.settings.restorePoint && state.info.elevated && "restorePoint",
    mode === "eradicate" && "processes",
    "uninstaller",
    mode === "eradicate" && "services",
    "scan",
  ].filter(Boolean);
  let current = phases[0];

  const draw = () => {
    const at = phases.indexOf(current);
    const rows = phases.map((phase, i) => {
      const status = i < at ? "done" : i === at ? "now" : "waiting";
      return h(
        "div",
        { class: `row ${status}` },
        status === "done"
          ? icon("check")
          : status === "now"
            ? h("span", { class: "spinner small" })
            : ordinal(i + 1),
        h("div", { class: "grow" }, t(`phase_${phase}`)),
      );
    });
    show(
      h(
        "div",
        { class: "center" },
        programIcon(program, true),
        h("h1", {}, t("working", { name })),
        h("div", { class: "list phases" }, rows),
        current === "uninstaller" && [
          h("p", { class: "muted" }, t("uninstallerHint")),
          button(t("skipWait"), () => invoke("skip_wait"), { kind: "quiet" }),
        ],
      ),
    );
  };

  state.step = 3;
  setLocked(true);
  draw();
  const stop = await listen("phase", ({ payload }) => {
    current = payload;
    draw();
  });
  try {
    const { outcome, warnings } = await invoke("begin", { id: program.id, mode });
    if (warnings.includes("restorePoint")) toast(t("restorePointFailed"));
    if (outcome === "windowsBusy") {
      setLocked(false);
      showWindowsBusy(program, mode);
      return;
    }
    const force = mode === "eradicate" && program.kind !== "store";
    if (outcome !== "removed" && !force) {
      setLocked(false);
      showStillInstalled(program, mode, outcome);
      return;
    }
    current = "scan";
    draw();
    const leftovers = await invoke("scan");
    setLocked(false);
    reviewStep(program, leftovers, outcome !== "removed");
  } catch (error) {
    setLocked(false);
    showError(error);
    goTo(2);
  } finally {
    stop();
  }
}

const showWindowsBusy = (program, mode) =>
  show(
    message("warning", t("windowsBusyTitle"), t("windowsBusyBody"), [
      button(t("back"), () => goTo(2)),
      button(t("tryAgain"), () => runRemoval(program, mode), { kind: "primary" }),
    ], "warn"),
  );

function showStillInstalled(program, mode, outcome) {
  const name = isolate(program.name);
  const store = program.kind === "store";
  const missing = outcome === "noUninstaller";
  const force = () => {
    state.mode = "eradicate";
    goTo(2);
  };
  show(
    message(
      "warning",
      t(missing ? "noUninstallerTitle" : "stillTitle", { name }),
      t(missing ? "noUninstallerBody" : store ? "stillStoreBody" : "stillBody"),
      [
        button(t("back"), () => goTo(2)),
        !missing && button(t("tryAgain"), () => runRemoval(program, mode)),
        !store && button(t("force"), force, { kind: "primary", symbol: "flame" }),
      ].filter(Boolean),
      "warn",
    ),
  );
}

// --------------------------------------------------- 3 review the leftovers

const categories = {
  files: "folder",
  shortcuts: "link",
  registry: "database",
  startup: "power",
  services: "server",
  tasks: "calendar",
};

/** Nothing would be left to delete if the user's own files stay. */
const onlyPersonal = (l) => l.personal && l.personalBytes >= l.sizeBytes;

function reviewStep(program, leftovers, stillInstalled, byName = false) {
  const name = isolate(program.name);
  if (leftovers.length === 0) {
    state.step = 4;
    renderStepper();
    show(message("check", t("cleanTitle"), t(byName ? "cleanByName" : "cleanText", { name }), [anotherButton()], "good"));
    return;
  }
  const selected = new Set(leftovers.filter((l) => l.preselected).map((l) => l.id));
  const refreshers = [];
  const personal = leftovers.filter((l) => l.personal);
  // The user's own files stay where they are unless the user says otherwise.
  const keep = { personal: personal.length > 0 };
  const untouched = (l) => keep.personal && onlyPersonal(l);
  const refresh = () => {
    for (const l of leftovers) if (untouched(l)) selected.delete(l.id);
    refreshers.forEach((f) => f());
  };
  const sizeOf = (items) =>
    items
      .filter((l) => selected.has(l.id))
      .reduce((sum, l) => sum + l.sizeBytes - (keep.personal ? l.personalBytes : 0), 0);

  const groups = Object.entries(categories)
    .map(([category, symbol]) => [category, symbol, leftovers.filter((l) => l.category === category)])
    .filter(([, , items]) => items.length > 0)
    .map(([category, symbol, items], i) => {
      const all = h("input", {
        type: "checkbox",
        class: "checkbox",
        "aria-label": t(category),
        onchange: () => {
          items.forEach((l) => (all.checked ? selected.add(l.id) : selected.delete(l.id)));
          refresh();
        },
      });
      const count = h("span", { class: "muted" });
      const size = h("div", { class: "cell" });
      refreshers.push(() => {
        const n = items.filter((l) => selected.has(l.id)).length;
        all.checked = n === items.length;
        all.indeterminate = n > 0 && n < items.length;
        count.textContent = t("progress", { done: n, total: items.length });
        const bytes = sizeOf(items);
        size.textContent = bytes ? formatSize(bytes) : "";
      });
      // Only what needs a decision starts open. Nobody has to read the rest.
      const undecided = items.filter((l) => !l.preselected && !onlyPersonal(l)).length;
      const open = undecided > 0 && items.length <= 12;
      const group = h("div", { class: `list group ${open ? "" : "closed"}` });
      const head = h(
        "button",
        {
          class: "grow group-toggle",
          "aria-expanded": String(open),
          onclick: () => head.setAttribute("aria-expanded", String(!group.classList.toggle("closed"))),
        },
        ordinal(i + 1),
        icon(symbol),
        h("div", { class: "grow" }, h("strong", {}, t(category)), h("div", { class: "sub" }, t(`${category}Text`))),
        undecided > 0 && h("span", { class: "badge warn" }, t("undecided", { n: undecided })),
        count,
        size,
        icon("down", "arrow"),
      );
      group.append(
        h("div", { class: "row group-head" }, all, head),
        h("div", { class: "items" }, items.map((l) => leftoverRow(l, selected, keep, refresh, refreshers))),
      );
      return group;
    });

  const label = h("span", { class: "label" });
  const remove = button(
    t("remove"),
    () =>
      clean(
        program,
        leftovers.filter((l) => selected.has(l.id)),
        // Only when nothing that surely belongs to it stays is the program gone.
        leftovers.every((l) => selected.has(l.id) || !l.preselected),
        keep.personal,
      ),
    { kind: "primary", symbol: "trash" },
  );
  refreshers.push(() => {
    const size = formatSize(sizeOf(leftovers));
    label.textContent = t("selected", { n: selected.size, total: leftovers.length, size });
    remove.disabled = selected.size === 0;
  });
  const setAll = (on) => {
    selected.clear();
    if (on) leftovers.forEach((l) => selected.add(l.id));
    refresh();
  };
  show(
    [
      h(
        "div",
        { class: "heading split" },
        h(
          "div",
          { class: "grow" },
          h("h1", {}, t("reviewTitle", { name })),
          h("p", { class: "muted" }, t(byName ? "reviewByName" : "reviewText")),
        ),
        button(t("selectAll"), () => setAll(true), { kind: "quiet" }),
        button(t("selectNone"), () => setAll(false), { kind: "quiet" }),
      ),
      stillInstalled && note(t("reviewForce"), "warn"),
      personal.length > 0 && keepCard(personal, keep, refresh),      groups,
    ],
    [button(t("cancel"), restart), label, remove],
  );
  refresh();
}

const reasons = {
  similarName: "reasonSimilarName",
  publisherFolder: "reasonPublisherFolder",
  holdsProgram: "reasonHoldsProgram",
};

function describe(leftover, keepPersonal) {
  if (leftover.personal)
    return t(keepPersonal ? "personalStays" : "personalInside", { path: isolate(leftover.personal) });
  if (leftover.sharedWith) return t("sharedWith", { name: isolate(leftover.sharedWith) });
  return leftover.reason in reasons ? t(reasons[leftover.reason]) : "";
}

/** The switch that decides about saved games, documents and bookmarks. */
const keepCard = (personal, keep, refresh) =>
  h(
    "div",
    { class: "list keep" },
    h(
      "label",
      { class: "row" },
      icon("shield"),
      h(
        "div",
        { class: "grow" },
        h("strong", {}, t("keepFiles")),
        h("div", { class: "sub wrap" }, t("keepFilesText")),
        personal.slice(0, 3).map((l) => h("div", { class: "path" }, l.personal)),
      ),
      h("input", {
        type: "checkbox",
        class: "switch",
        checked: true,
        onchange: (event) => {
          keep.personal = event.target.checked;
          refresh();
        },
      }),
    ),
  );

function leftoverRow(leftover, selected, keep, refresh, refreshers) {
  const box = h("input", {
    type: "checkbox",
    class: "checkbox",
    onchange: () => {
      if (box.checked) selected.add(leftover.id);
      else selected.delete(leftover.id);
      refresh();
    },
  });
  const details = h("div", { class: "sub" });
  refreshers.push(() => {
    box.checked = selected.has(leftover.id);
    box.disabled = Boolean(keep.personal && onlyPersonal(leftover));
    details.textContent = describe(leftover, keep.personal);
  });

  const onDisk = leftover.category === "files" || leftover.category === "shortcuts";
  return h(
    "label",
    { class: "row" },
    box,
    h(
      "div",
      { class: "grow" },
      h("div", { class: "path" }, leftover.display),
      details,
    ),
    leftover.personal && h("span", { class: "badge warn" }, t("yourFiles")),
    leftover.confidence === "possible" && h("span", { class: "badge warn" }, t("possible")),
    leftover.sizeBytes > 0 && h("div", { class: "cell" }, formatSize(leftover.sizeBytes)),
    onDisk &&
      iconButton("folder", t("show"), (event) => {
        // The button lies inside the label of the checkbox.
        event.preventDefault();
        invoke("reveal_leftover", { id: leftover.id }).catch(showError);
      }),
  );
}

async function clean(program, items, everything, keepPersonal) {
  const uncertain = items.filter((l) => l.confidence === "possible").length;
  if (!keepPersonal && items.some((l) => l.personal)) {
    const confirmed = await ask({
      title: t("personalTitle"),
      text: t(state.settings.keepBackups ? "personalBody" : "personalPermanent"),
      confirm: t("remove"),
    });
    if (!confirmed) return;
  } else if (uncertain > 0) {
    const confirmed = await ask({
      title: t("possibleTitle"),
      text: t(state.settings.keepBackups ? "possibleBody" : "possiblePermanent", { n: uncertain }),
      confirm: t("remove"),
    });
    if (!confirmed) return;
  }
  const bar = h("div");
  const text = h("p", { class: "muted" }, " ");
  setLocked(true);
  show(
    h(
      "div",
      { class: "center" },
      programIcon(program, true),
      h("h1", {}, t("cleaning")),
      h("div", { class: "bar" }, bar),
      text,
    ),
  );
  const stop = await listen("progress", ({ payload: { done, total } }) => {
    bar.style.width = `${total ? (done / total) * 100 : 100}%`;
    text.textContent = t("progress", { done, total });
  });
  try {
    const report = await invoke("clean", { ids: items.map((l) => l.id), keepPersonal });
    setLocked(false);
    resultStep(program, report, everything);
  } catch (error) {
    setLocked(false);
    showError(error);
    restart();
  } finally {
    stop();
  }
}

// ---------------------------------------------------------------- 4 result

const anotherButton = () => button(t("another"), restart, { kind: "primary" });

function resultStep(program, report, everything) {
  const name = isolate(program.name);
  const complete = report.failed.length === 0 && report.afterRestart.length === 0;
  const days = state.settings.backupDays;
  const title = !complete ? "resultPartly" : everything ? "resultTitle" : "resultSelected";
  state.step = 4;
  renderStepper();
  show(
    h(
      "div",
      { class: "center" },
      h("div", { class: `medal ${complete ? "good" : "warn"}` }, icon(complete ? "check" : "warning")),
      h("h1", {}, t(title, { name })),
      h("p", {}, t("resultText", { n: report.removed, size: formatSize(report.sizeBytes) })),
      report.backupId &&
        h("p", { class: "muted" }, t(days ? "resultBackup" : "resultBackupForever", { days })),
      report.afterRestart.length > 0 &&
        note(t("restartNote", { n: report.afterRestart.length }), "warn"),
      report.kept.length > 0 && note([t("keptNote"), report.kept.map((path) => h("span", { class: "path" }, path))]),
      failureList("failedNote", report.failed),
      h(
        "div",
        { class: "buttons" },
        report.backupId &&
          button(t("undo"), () => restore(report.backupId, program.name, report.removed), { symbol: "undo" }),
        report.backupId &&
          report.afterRestart.length === 0 &&
          button(t("freeNow"), () => deleteBackups([report.backupId], program.name), { symbol: "trash" }),
        anotherButton(),
      ),
    ),
  );
}

function failureList(title, failures) {
  if (failures.length === 0) return null;
  return [
    h("p", {}, t(title, { n: failures.length })),
    h(
      "div",
      { class: "list failures" },
      failures.map((f) =>
        h("div", { class: "row" }, h("div", { class: "path" }, f.display), h("div", { class: "muted path" }, f.error)),
      ),
    ),
  ];
}

// ----------------------------------------------------------------- backups

async function backupsPage() {
  const { items, sizeBytes } = await invoke("backups");
  if (items.length === 0) return message("archive", t("backupsEmpty"), t("backupsEmptyHint"));
  return [
    h(
      "div",
      { class: "heading split" },
      h(
        "div",
        { class: "grow" },
        h("h1", {}, t("backups")),
        h("p", { class: "muted" }, t("backupsText"), " ", t("backupsTotal", { size: formatSize(sizeBytes) })),
      ),
      button(t("deleteAll"), () => deleteBackups(items.map((b) => b.id)), { symbol: "trash" }),
    ),
    h(
      "div",
      { class: "list" },
      items.map((backup, i) =>
        h(
          "div",
          { class: "row" },
          ordinal(i + 1),
          h(
            "div",
            { class: "grow" },
            h("div", { class: "title" }, h("bdi", { class: "name" }, backup.program)),
            h("div", { class: "sub" }, `${formatDate(backup.created)} · ${t(backup.mode)}`),
          ),
          h("div", { class: "cell" }, formatSize(backup.sizeBytes)),
          button(t("restore"), () => restore(backup.id, backup.program, backup.items), { symbol: "undo" }),
          iconButton("trash", t("delete"), () => deleteBackups([backup.id], backup.program)),
        ),
      ),
    ),
  ];
}

async function restore(id, program, n) {
  const confirmed = await ask({
    title: t("restoreTitle", { name: isolate(program) }),
    text: t("restoreBody", { n }),
    confirm: t("restore"),
  });
  if (!confirmed) return;
  const failures = await busyWith(() => invoke("restore_backup", { id }));
  if (!failures) return;
  if (failures.length === 0) {
    toast(t("restored"));
  } else {
    closeOverlay();
    show(
      h(
        "div",
        { class: "center" },
        h("div", { class: "medal warn" }, icon("warning")),
        failureList("restoredPartly", failures),
        h("div", { class: "buttons" }, button(t("close"), restart, { kind: "primary" })),
      ),
    );
    return;
  }
  afterBackupChange();
}

function afterBackupChange() {
  if (state.overlay) drawOverlay();
  // The list of programs may have changed, and a result still offers to undo
  // what is no longer there. Only a review in progress is left alone.
  if (state.step !== 3) restart();
}

/** Deletes one backup of a program, or all of them when no program is named. */
async function deleteBackups(ids, program) {
  const confirmed = await ask({
    title: t(program ? "deleteTitle" : "deleteAllTitle"),
    text: program ? t("deleteBody", { name: isolate(program) }) : t("deleteAllBody"),
    confirm: t("delete"),
  });
  if (!confirmed) return;
  const deleted = await busyWith(async () => {
    for (const id of ids) await invoke("delete_backup", { id });
    return true;
  });
  if (deleted) toast(t("deleted"));
  afterBackupChange();
}

async function busyWith(work) {
  setLocked(true);
  document.body.classList.add("busy");
  try {
    return await work();
  } catch (error) {
    showError(error);
    return null;
  } finally {
    document.body.classList.remove("busy");
    setLocked(false);
  }
}

// ---------------------------------------------------------------- settings

const settingRow = (title, text, control) =>
  h(
    "label",
    { class: "row" },
    h("div", { class: "grow" }, h("div", {}, t(title)), text && h("div", { class: "sub wrap" }, t(text))),
    control,
  );

const toggle = (key) =>
  h("input", {
    type: "checkbox",
    class: "switch",
    checked: state.settings[key],
    onchange: (event) => changeSetting(key, event.target.checked),
  });

function select(key, options) {
  const read = (value) => (key === "backupDays" ? Number(value) : value);
  return h(
    "select",
    { onchange: (event) => changeSetting(key, read(event.target.value)) },
    options.map(([value, label]) =>
      h("option", { value: String(value), selected: state.settings[key] === value }, label),
    ),
  );
}

const settingsPage = () => [
  heading(t("settings")),
  h("h2", { class: "label-above" }, t("general")),
  h(
    "div",
    { class: "list" },
    settingRow(
      "language",
      null,
      select("language", [
        ["auto", t("automatic")],
        ...Object.entries(languages).map(([code, texts]) => [code, texts.languageName]),
      ]),
    ),
    settingRow(
      "theme",
      null,
      select("theme", [
        ["dark", t("dark")],
        ["light", t("light")],
        ["system", t("automatic")],
      ]),
    ),
  ),
  h("h2", { class: "label-above" }, t("protection")),
  h(
    "div",
    { class: "list" },
    settingRow("restorePoint", "restorePointText", toggle("restorePoint")),
    settingRow("keepBackups", "keepBackupsText", toggle("keepBackups")),
    state.settings.keepBackups &&
      settingRow(
        "backupDays",
        "backupDaysText",
        select("backupDays", [...[7, 30, 90].map((n) => [n, t("days", { n })]), [0, t("never")]]),
      ),
  ),
  h("h2", { class: "label-above" }, t("about")),
  h(
    "div",
    { class: "list" },
    h(
      "div",
      { class: "row" },
      h(
        "div",
        { class: "grow" },
        h("div", {}, h("bdi", {}, `Uproot ${state.info.version}`)),
        h("div", { class: "sub wrap" }, t("aboutText")),
      ),
    ),
  ),
];

async function changeSetting(key, value) {
  state.settings = { ...state.settings, [key]: value };
  applySettings();
  if (key === "language") {
    renderFrame();
    // Steps 3 and 4 hold choices and results, which drawing again would lose.
    if (state.step <= 2) goTo(state.step);
    else renderStepper();
  }
  if (state.overlay) drawOverlay();
  try {
    await invoke("set_settings", { settings: state.settings });
  } catch (error) {
    showError(error);
  }
}

const prefersLight = matchMedia("(prefers-color-scheme: light)");
prefersLight.addEventListener("change", () => applySettings());

function applySettings() {
  const { language: choice, theme } = state.settings;
  setLanguage(choice);
  const light = theme === "light" || (theme === "system" && prefersLight.matches);
  document.documentElement.dataset.theme = light ? "light" : "dark";
}

// ------------------------------------------------------------------- frame

function renderFrame() {
  setIconButton("language", "globe", t("switchLanguage"));
  setIconButton("backups", "archive", t("backups"));
  setIconButton("settings", "settings", t("settings"));
  setIconButton("minimize", "minimize", t("minimize"));
  setIconButton("maximize", "maximize", t("maximize"));
  setIconButton("close", "x", t("closeWindow"));
  const { elevated, otherUser, wrongArchitecture } = state.info;
  $("banner").replaceChildren(
    ...[
      wrongArchitecture && note(t("wrongArchitecture"), "warn"),
      !elevated && note(t("notElevated"), "warn"),
      elevated && otherUser && note(t("otherUser", { user: isolate(otherUser) }), "warn"),
    ].filter(Boolean),
  );
}

function renderStepper() {
  const labels = ["stepChoose", "stepMethod", "stepReview", "stepDone"];
  $("stepper").replaceChildren(
    ...labels.map((label, i) => {
      const step = i + 1;
      const done = step < state.step;
      const status = done ? "done" : step === state.step ? "now" : "";
      // Going back is possible to the first two steps, where nothing has run.
      const open = done && !state.locked && (step === 1 || state.step === 2);
      return h(
        "li",
        { class: status, "aria-current": step === state.step ? "step" : null },
        h(
          "button",
          { disabled: !open, onclick: () => (state.step > 2 ? restart() : goTo(step)) },
          h("span", { class: "bubble" }, done ? icon("check") : String(step)),
          h("span", {}, t(label)),
        ),
      );
    }),
  );
}

function setLocked(locked) {
  state.locked = locked;
  $("tools").inert = locked;
  renderStepper();
}

/** Puts content into the step, with an optional bar of actions below it. */
function show(content, actions = []) {
  const changed = $("page").dataset.step !== String(state.step);
  $("page").dataset.step = state.step;
  $("page").replaceChildren(...[content].flat(Infinity).filter(Boolean));
  if (changed) $("page").scrollTop = 0;
  $("actionbar").replaceChildren(...actions);
  $("actionbar").hidden = actions.length === 0 || state.overlay !== null;
}

/** Steps 1 and 2 can be drawn at any time; 3 and 4 follow from a removal. */
function goTo(step) {
  state.step = step;
  renderStepper();
  if (step === 1) chooseStep();
  else methodStep();
}

/** Back to the start, with a fresh look at what is installed. */
function restart() {
  state.program = null;
  state.query = "";
  state.step = 1;
  renderStepper();
  return load();
}

async function load() {
  state.loading = true;
  iconCache.clear();
  chooseStep();
  try {
    state.programs = await invoke("load");
  } catch (error) {
    showError(error);
  }
  state.loading = false;
  if (state.step === 1) chooseStep();
}

let drawing = 0;

async function drawOverlay() {
  const turn = ++drawing;
  const content = state.overlay === "backups" ? await backupsPage() : settingsPage();
  if (turn !== drawing) return;
  $("overlay").replaceChildren(
    h("div", {}, button(t("back"), closeOverlay, { kind: "quiet back", symbol: "back" })),
    ...[content].flat(Infinity).filter(Boolean),
  );
}

function openOverlay(name) {
  if (state.overlay === name) return closeOverlay();
  state.overlay = name;
  updateOverlay();
  $("overlay").replaceChildren();
  $("overlay").scrollTop = 0;
  drawOverlay().catch(showError);
}

function closeOverlay() {
  drawing += 1;
  state.overlay = null;
  updateOverlay();
  // The options of step 2 are also settings and may have changed.
  if (state.step === 2) methodStep();
}

function updateOverlay() {
  const open = state.overlay !== null;
  $("overlay").hidden = !open;
  $("page").hidden = open;
  $("stepper").hidden = open;
  $("actionbar").hidden = open || $("actionbar").childElementCount === 0;
  for (const name of ["backups", "settings"])
    $(name).setAttribute("aria-pressed", String(state.overlay === name));
}

// ------------------------------------------------------------------ events

$("minimize").onclick = () => appWindow.minimize();
$("maximize").onclick = () => appWindow.toggleMaximize();
$("close").onclick = () => appWindow.close();
$("backups").onclick = () => openOverlay("backups");
$("settings").onclick = () => openOverlay("settings");
$("language").onclick = () => changeSetting("language", language() === "ar" ? "en" : "ar");

function goBack() {
  if (state.locked || $("dialog").open) return;
  if (state.overlay) closeOverlay();
  else if (state.step === 2) goTo(1);
}

document.addEventListener("keydown", (event) => {
  if (state.locked || $("dialog").open) return;
  if (event.ctrlKey && event.key.toLowerCase() === "f") {
    event.preventDefault();
    $("search")?.focus();
  } else if (event.key === "F5") {
    event.preventDefault();
    if (state.step === 1) load();
  } else if (event.key === "Escape" || (event.altKey && event.key === "ArrowLeft")) {
    goBack();
  }
});
// The user may have closed the program or saved files in the meantime.
window.addEventListener("focus", () => {
  if (state.step === 2 && !state.overlay && state.program.guard !== "blocked") drawChecks(state.program);
});
// The back button of a mouse.
document.addEventListener("mouseup", (event) => event.button === 3 && goBack());
document.addEventListener("contextmenu", (event) => {
  if (!event.target.closest("input, .path")) event.preventDefault();
});

// ------------------------------------------------------------------- start

[state.info, state.settings] = await Promise.all([invoke("info"), invoke("get_settings")]);
applySettings();
renderFrame();
renderStepper();
const loaded = load();
await appWindow.show();
await loaded;
