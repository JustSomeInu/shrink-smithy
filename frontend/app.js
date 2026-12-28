"use strict";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);

const state = {
  hw: null,
  config: null,
  presets: [],
  /** path -> { path, status: 'scanning'|'ready'|'error', info?, error?, tests?, edit?, savings? } */
  sources: new Map(),
  jobs: [],
  /** Running test encode: { path, progress }, or for the savings of the list: { savings: { done, of, progress } }. */
  testing: null,
  /** Advanced Mode settings (mirrors AdvancedSettings in advanced.rs). */
  adv: null,
  /** Source path whose tracks drive the audio/subtitle builder and the preview. */
  refSource: null,
  /** What the watch folder is doing (WatchStatus in watch.rs). */
  watch: null,
  /** Why the queue waits (HoldStatus in hold.rs). */
  hold: { reason: null, carry_on: false },
  /** Speech models and languages (Info in subtitles.rs). */
  captions: null,
  /** Speech model the user is asked about or that is being downloaded: { id, on, bytes }. */
  model: null,
};
const isAdvanced = () => state.config?.mode === "advanced";

// ── Formatting ─────────────────────────────────────────
const pad = (n) => String(n).padStart(2, "0");
function fmtDuration(s) {
  if (s == null || !isFinite(s)) return "--:--:--";
  s = Math.max(0, Math.round(s));
  return `${pad(Math.floor(s / 3600))}:${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}`;
}
function fmtBytes(b) {
  if (!b) return "—";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (b >= 1024 && i < u.length - 1) { b /= 1024; i++; }
  return `${decimal(b.toFixed(i > 1 ? 1 : 0))} ${u[i]}`;
}
/** "−62%" / "+4%" for an output compared to its source. */
function fmtChange(before, after) {
  const pct = Math.round((after / before - 1) * 100);
  return `${pct > 0 ? "+" : pct < 0 ? "−" : ""}${Math.abs(pct)}%`;
}
const changeTag = (before, after) =>
  `<span class="${after > before ? "grew" : "saved"}">${fmtChange(before, after)}</span>`;
const basename = (p) => p.split(/[\\/]/).pop();
function esc(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
}

let toastTimer;
function toast(msg, error = null) {
  $("toastText").textContent = msg;
  $("toastReport").hidden = error == null;
  $("toastReport").onclick = () => copyReport($("toastReport"), error);
  $("toast").hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => ($("toast").hidden = true), error == null ? 6000 : 12000);
}
/** An error, with a report to copy, which stays English. */
const fail = (e, key = "{error}") => toast(t(key, { error: tb(e) }), String(e));

/** Copies text and says so on the button. */
async function copyText(button, text) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const area = document.createElement("textarea");
    area.value = text;
    document.body.append(area);
    area.select();
    document.execCommand("copy");
    area.remove();
  }
  const label = button.dataset.label ??= button.textContent;
  button.textContent = t("Copied");
  setTimeout(() => (button.textContent = label), 1200);
}

/** Copies what is useful to track down an error. Nothing is sent anywhere. */
async function copyReport(button, error, job = null) {
  try {
    await copyText(button, await invoke("error_report", { error, job }));
  } catch (e) {
    toast(tb(e));
  }
}

// ── Hardware ───────────────────────────────────────────
async function detectHardware() {
  const pill = $("hwPill");
  try {
    state.hw = await invoke("detect_hardware");
  } catch (e) {
    pill.className = "pill pill-error";
    $("hwLabel").textContent = t("HandBrakeCLI unavailable");
    $("hwEncoder").textContent = t("offline");
    pill.title = tb(e);
    fail(e);
    return;
  }
  const hw = state.hw;
  pill.className = "pill" + (hw.vendor === "software" ? " pill-software" : "");
  pill.title = [
    t("Graphics cards: {names}", { names: hw.gpus.map(tb).join(", ") || t("none found") }),
    t("Hardware encoders: {names}", { names: hw.hardware_encoders.join(", ") || t("none") }),
    `H.265 → ${hw.h265_encoder}   H.264 → ${hw.h264_encoder}`,
    ...(hw.gpu_problem ? [tb(hw.gpu_problem)] : []),
  ].join("\n");
  $("hwLabel").textContent = tb(hw.label);
  renderGpuNotice();
  $("cliInfo").textContent = hw.cli_path;
  $("cliInfo").title = hw.cli_path;

  const sel = $("encoderOverride");
  sel.innerHTML = "";
  sel.append(new Option(`Auto · ${hw.h265_encoder}`, ""));
  const groups = [
    [t("Hardware"), hw.available_encoders.filter((e) => hw.hardware_encoders.includes(e))],
    [t("Software"), hw.available_encoders.filter((e) => !hw.hardware_encoders.includes(e))],
  ];
  for (const [label, list] of groups) {
    if (!list.length) continue;
    const g = document.createElement("optgroup");
    g.label = label;
    list.forEach((e) => g.append(new Option(e, e)));
    sel.append(g);
  }
  sel.disabled = false;
  const ov = state.config?.encoder_override;
  sel.value = ov && hw.available_encoders.includes(ov) ? ov : "";
  renderHwTag();
  renderPresets();
}

/** HandBrake's new support for AMD and Intel cards with the usual Linux drivers. */
const linuxGpu = () => ["vaapi_h265", "vaapi_h264"].find((e) => state.hw?.available_encoders.includes(e));

/** Says why a graphics card that is there is not used, and offers what can be done. */
function renderGpuNotice() {
  const hw = state.hw;
  const offer = hw?.vendor === "software" && linuxGpu();
  const taken = state.config?.encoder_override?.startsWith("vaapi_");
  $("gpuProblem").textContent = offer
    ? t("Your graphics card can encode with HandBrake's new Linux support, which is still experimental. If it fails, the processor takes over.")
    : tb(hw?.gpu_problem);
  $("gpuTry").hidden = !offer;
  $("gpuNotice").hidden = !(offer || hw?.gpu_problem) || taken || !!state.config?.gpu_notice_off;
}

function renderHwTag() {
  const ov = state.config?.encoder_override;
  $("hwEncoder").textContent = ov || state.hw?.h265_encoder || "—";
  if (state.hw) $("hwLabel").textContent = ov?.startsWith("vaapi_") ? `${state.hw.gpus[0] ? tb(state.hw.gpus[0]) : t("Graphics card")} · ${t("experimental")}` : tb(state.hw.label);
  $("hwEncoder").title = ov ? t("Chosen by hand") : t("Found automatically");
}

/** Mirrors presets.rs so the cards show which encoder each goal will use. */
function presetEncoder(id) {
  const hw = state.hw;
  if (!hw) return "";
  const ov = state.config?.encoder_override;
  const valid = ov && hw.available_encoders.includes(ov) ? ov : null;
  const is264 = (e) => e.includes("h264") || e.startsWith("x264");
  switch (id) {
    case "balanced": return valid || hw.h265_encoder;
    case "archive": return hw.available_encoders.includes("x265_10bit") ? "x265_10bit" : "x265";
    case "compact": return "x264";
    case "h264_1080p": return valid && is264(valid) ? valid : hw.h264_encoder;
    case "smallest": return valid?.includes("av1") ? valid : hw.available_encoders.includes("svt_av1_10bit") ? "svt_av1_10bit" : "svt_av1";
  }
  return "";
}

// ── Config ─────────────────────────────────────────────
let saving = Promise.resolve();
/** Saves run one after another, so a slow one cannot undo a later one. Resolves to success. */
function saveConfig(patch) {
  return (saving = saving.then(async () => {
    // Always persist the live Advanced settings so no save writes a stale copy.
    const next = { ...state.config, advanced: state.adv ?? state.config.advanced ?? null, ...patch };
    let ok = true;
    try {
      state.config = await invoke("save_config", { config: next });
    } catch (e) {
      ok = false;
      fail(e, N("Could not save settings: {error}"));
    }
    renderSettings();
    return ok;
  }));
}

function renderSettings() {
  const c = state.config;
  const out = $("outputDir");
  if (c.output_dir) {
    out.textContent = `\u200e${c.output_dir}`; // the box is right-to-left to cut off the start
    out.title = c.output_dir;
    out.classList.remove("default");
  } else {
    out.textContent = t("Same as source");
    out.title = t("Each file is written next to its source");
    out.classList.add("default");
  }
  $("resetOutput").disabled = !c.output_dir;
  if (document.activeElement !== $("suffix")) $("suffix").value = c.suffix;
  const preset = state.presets.find((p) => p.id === c.preset);
  const first = state.refSource || [...state.sources.keys()][0];
  const stem = first ? basename(first).replace(/\.[^.]+$/, "") : "clip";
  const ext = isAdvanced() && state.adv ? advExt() : preset?.container ?? "mp4";
  $("suffixPreview").textContent = `→ ${stem}${$("suffix").value}.${ext}`;
  renderHwTag();
  renderPresets();
  renderWatch();
  renderFinish();
  renderFit();
  renderCaptions();
  $("pauseOnBattery").checked = c.pause_on_battery;
  schedulePreview();
  scheduleSpace();
  renderSavings();
}

function renderPresets() {
  const list = $("presetList");
  list.innerHTML = "";
  for (const p of state.presets) {
    const el = document.createElement("div");
    el.className = "preset" + (state.config?.preset === p.id ? " active" : "");
    el.setAttribute("role", "radio");
    el.setAttribute("aria-checked", state.config?.preset === p.id);
    el.tabIndex = 0;
    el.innerHTML = `
      <div class="p-name"><span>${esc(tb(p.name))}</span>
        <span class="p-enc">${esc(presetEncoder(p.id))} · ${esc(p.container)}</span></div>
      <div class="p-desc" title="${esc(tb(p.detail))}">${esc(tb(p.description))}</div>`;
    const choose = () => state.config.preset !== p.id && saveConfig({ preset: p.id });
    el.addEventListener("click", choose);
    el.addEventListener("keydown", (e) => (e.key === "Enter" || e.key === " ") && choose());
    list.append(el);
  }
}

// ── Sources ────────────────────────────────────────────
async function addPaths(paths) {
  let files;
  try {
    files = await invoke("expand_paths", { paths });
  } catch (e) {
    return fail(e);
  }
  const fresh = files.filter((f) => !state.sources.has(f));
  if (!files.length) return toast(t("No supported video files found."));
  fresh.forEach((f) => state.sources.set(f, { path: f, status: "scanning" }));
  renderSources();
  // Scan with modest concurrency; each scan spawns a HandBrakeCLI process.
  const queue = [...fresh];
  const workers = Array.from({ length: Math.min(3, queue.length) }, async () => {
    while (queue.length) {
      const path = queue.shift();
      try {
        const info = await invoke("scan_file", { path });
        if (state.sources.has(path)) state.sources.set(path, { path, status: "ready", info });
      } catch (e) {
        if (state.sources.has(path)) state.sources.set(path, { path, status: "error", error: String(e) });
      }
      renderSources();
    }
  });
  await Promise.all(workers);
}

function renderSources() {
  const list = $("sourceList");
  list.innerHTML = "";
  for (const s of state.sources.values()) {
    const li = document.createElement("li");
    let meta, badge;
    if (s.status === "scanning") {
      meta = `<span class="mono">${esc(s.path)}</span>`;
      badge = `<span class="badge scanning">${t("SCANNING")}</span>`;
    } else if (s.status === "error") {
      meta = `<span class="err">${esc(tb(s.error))}</span>`;
      badge = `<button class="btn btn-ghost report-btn" title="${t("Copies what helps to track down the error. Nothing is sent.")}">${t("Copy report")}</button><span class="badge error">${t("ERROR")}</span>`;
    } else {
      const i = s.info;
      const audio = i.audio_tracks.length;
      const subs = i.subtitle_tracks.length;
      meta = `<span class="mono"><b>${i.width}×${i.height}</b> · ${decimal(i.fps.toFixed(2))} fps · ` +
        `<b>${esc(i.video_codec)}</b> · ${fmtDuration(i.duration_secs)} · ${fmtBytes(i.size_bytes)} · ` +
        `${tn(audio, "{n} audio|one", "{n} audio")}${subs ? ` · ${tn(subs, "{n} subs|one", "{n} subs")}` : ""}</span>`;
      badge = `<span class="badge">${esc(i.video_codec.toUpperCase() || "VIDEO")}</span>`;
      li.title = i.audio_tracks.map((a) => `${t("Audio")} ${a.index}: ${a.description}`).join("\n");
    }
    li.innerHTML = `
      <div><div class="name">${esc(basename(s.path))}</div><div class="meta">${meta}</div></div>
      <div class="src-actions"><span class="src-est mono" data-path="${esc(s.path)}"></span>${badge}<button class="btn edit-btn" title="${t("Crop and trim this file")}">${t("Edit")}</button><button class="btn test-btn"></button></div>
      <button class="btn btn-ghost icon-btn remove" title="${t("Remove")}">×</button>`;
    li.querySelector(".remove").addEventListener("click", () => {
      dropSources([s.path]);
      renderSources();
    });
    const report = li.querySelector(".report-btn");
    report?.addEventListener("click", () => copyReport(report, s.error));
    const test = li.querySelector(".test-btn");
    test.dataset.path = s.path;
    test.hidden = s.status !== "ready";
    test.addEventListener("click", () => (state.testing ? invoke("cancel_test").catch((e) => fail(e)) : testEncode(s.path)));
    const edit = li.querySelector(".edit-btn");
    edit.hidden = s.status !== "ready";
    edit.addEventListener("click", () => openEditor(s.path));
    if (s.edit) li.append(editLine(s));
    if (s.tests?.length) li.append(testResults(s));
    list.append(li);
  }
  renderTestButtons();
  $("holdStart").disabled = !!state.testing || !state.hw;
  const ready = [...state.sources.values()].filter((s) => s.status === "ready").length;
  $("sourceCount").textContent = state.sources.size;
  $("clearSources").disabled = state.sources.size === 0;
  $("dropzone").classList.toggle("compact", state.sources.size > 0);
  syncRefSource();
  const btn = $("startBtn");
  btn.disabled = ready === 0 || !state.hw || !!state.testing;
  btn.textContent = tn(ready, "Encode {n} file", "Encode {n} files");
  if (state.config) renderSettings();
}

/** What Crop & trim changed for a source, with a way back. */
function editLine(s) {
  const row = document.createElement("div");
  row.className = "edit-line mono";
  row.innerHTML = `<span>${esc(editSummary(s.info, s.edit))}</span>
    <button class="btn btn-ghost" title="${t("Encode the whole file with the crop from the settings")}">${t("Undo")}</button>`;
  row.querySelector("button").addEventListener("click", () => {
    s.edit = undefined;
    renderSources();
  });
  return row;
}

// ── Watch folder ───────────────────────────────────────
function watchText(w, cfg) {
  if (!cfg.enabled) return [cfg.dir ? `${t("Off")} · ${basename(cfg.dir) || cfg.dir}` : t("Off")];
  if (w.state === "missing") return [t("Folder not found, waiting"), true];
  if (w.error) return [tb(w.error), true];
  if (w.unreadable.length) {
    const n = w.unreadable.length;
    return [n > 1 ? t("{n} files cannot be read, waiting for changes", { n }) : t("{file} cannot be read, waiting for changes", { file: w.unreadable[0] }), true];
  }
  if (w.copying.length > 1) return [t("{n} files are still copying", { n: w.copying.length })];
  if (w.copying.length) return [t("{file} is still copying", { file: w.copying[0] })];
  if (w.added) return [t("{n} added · last {file}", { n: w.added, file: w.last })];
  return [w.state === "watching" ? t("Waiting for new videos") : t("Starting…")];
}

function renderWatch() {
  const cfg = state.config.watch;
  const [text, warn] = watchText(state.watch, cfg);
  $("watchBar").classList.toggle("on", cfg.enabled);
  $("watchBar").classList.toggle("warn", cfg.enabled && !!warn);
  $("watchStatus").textContent = text;
  $("watchStatus").title = [text, ...state.watch.copying, ...state.watch.unreadable].join("\n");
  $("watchToggle").hidden = !cfg.dir;
  $("watchToggle").textContent = cfg.enabled ? t("Turn off") : t("Turn on");
  $("watchPick").hidden = cfg.enabled;
  $("watchDetail").hidden = !cfg.enabled;
  $("watchDir").textContent = `\u200e${cfg.dir ?? ""}`;
  $("watchDir").title = cfg.dir ?? "";
  $("watchAuto").checked = cfg.auto_start;
}

const setWatch = (patch) => saveConfig({ watch: { ...state.config.watch, ...patch } });

/** A finished video from the watch folder; it comes with its scan. */
function addWatched(info) {
  if (state.sources.has(info.path)) return;
  state.sources.set(info.path, { path: info.path, status: "ready", info });
  renderSources();
}

// ── Test encodes ───────────────────────────────────────
const MAX_TESTS = 3; // results kept per source, to compare settings

/** Forgets sources along with their test clips. */
function dropSources(paths) {
  const ids = paths.flatMap((p) => (state.sources.get(p)?.tests ?? []).map((t) => t.id));
  if (ids.length) invoke("discard_tests", { ids }).catch(() => {});
  if (state.testing && paths.includes(state.testing.path)) invoke("cancel_test").catch(() => {});
  paths.forEach((p) => state.sources.delete(p));
  if (state.testing?.savings && !state.sources.size) invoke("cancel_test").catch(() => {});
}

const queueBusy = () => state.hold.reason !== "restored" &&
  state.jobs.some((j) => j.status === "queued" || j.status === "running");

function renderTestButtons() {
  const busy = queueBusy();
  document.querySelectorAll(".test-btn").forEach((b) => {
    const own = state.testing?.path === b.dataset.path;
    b.textContent = own ? `■ ${Math.floor(state.testing.progress)}%` : t("Test");
    b.disabled = !own && (!!state.testing || busy || !state.hw);
    b.classList.toggle("btn-danger", own);
    b.title = own ? t("Cancel test encode")
      : busy ? t("Test encodes are available when the queue is idle")
      : t("Encode 30 seconds from the middle with the current settings to check quality and projected size");
  });
  renderSavings();
}

function testResults(s) {
  const box = document.createElement("div");
  box.className = "tests mono";
  for (const r of s.tests) {
    const row = document.createElement("div");
    row.innerHTML = `
      <span class="t-label" title="${esc(r.title)}">${esc(r.label.split(" · ").map(tb).join(" · "))}</span>
      <span>${t("EST")} <b>${fmtBytes(r.est_size)}</b></span>
      ${s.info.size_bytes ? changeTag(s.info.size_bytes, r.est_size) : "<span></span>"}
      <span>${t("TIME")} <b>${fmtDuration(r.est_secs)}</b></span>
      <button class="btn cmp-btn" title="${t("Hold the original and the result side by side")}">${t("Compare")}</button>
      <button class="btn btn-ghost open-btn" title="${t("Open the {n} s clip in the video player", { n: Math.round(r.clip_secs) })}">${t("Open")}</button>`;
    row.querySelector(".cmp-btn").addEventListener("click", () => openCompare(s, r));
    row.querySelector(".open-btn").addEventListener("click", () =>
      invoke("open_test", { id: r.id }).catch((e) => fail(e)));
    box.append(row);
  }
  return box;
}

async function testEncode(path) {
  const s = state.sources.get(path);
  if (!s?.info || state.testing) return;
  state.testing = { path, progress: 0 };
  const title = presetName(isAdvanced() ? "advanced" : state.config.preset);
  renderSources();
  try {
    const res = await invoke("test_encode", {
      path,
      durationSecs: s.info.duration_secs,
      preset: state.config.preset,
      advanced: isAdvanced() ? state.adv : null,
      edit: s.edit ?? null,
    });
    if (res) {
      const tests = [...(s.tests ?? []), { ...res, title }];
      // The source may have been removed (or re-added) in the meantime.
      const drop = state.sources.get(path) === s ? tests.splice(0, tests.length - MAX_TESTS) : [res];
      if (state.sources.get(path) === s) s.tests = tests;
      if (drop.length) invoke("discard_tests", { ids: drop.map((t) => t.id) }).catch(() => {});
    }
  } catch (e) {
    fail(e, N("Test encode failed: {error}"));
  } finally {
    state.testing = null;
    renderSources();
  }
}

// ── Savings of the whole list ──────────────────────────
let savingsSeq = 0;

/** What a measurement depends on. One made with other settings counts again once those are back. */
const savingsKey = (s) => JSON.stringify([
  isAdvanced() ? state.adv : [state.config.preset, state.config.encoder_override],
  state.config.fit_mb, s.edit ?? null,
]);
const savingsSources = () => [...state.sources.values()].filter((s) => s.status === "ready")
  .map((s) => ({ media: s.info, edit: s.edit ?? null, measured: s.savings?.[savingsKey(s)] ?? null }));

async function renderSavings() {
  if (!state.config || (isAdvanced() && !state.adv)) return;
  const seq = ++savingsSeq;
  const sources = savingsSources();
  const running = state.testing?.savings;
  $("savings").hidden = !sources.length;
  if (!sources.length) return;

  const by = new Map(sources.map((s) => [s.media.path, s]));
  document.querySelectorAll(".src-est").forEach((el) => {
    const s = by.get(el.dataset.path);
    el.innerHTML = s?.measured ? `≈ ${fmtBytes(s.measured.size)} ${changeTag(s.media.size_bytes, s.measured.size)}` : "";
    el.title = s?.measured ? t("Estimated size of the finished file") : "";
  });

  const total = sources.some((s) => s.measured) ? await invoke("savings_total", { sources }).catch(() => null) : null;
  if (seq !== savingsSeq) return; // a newer call superseded this one
  const btn = $("savingsBtn");
  btn.textContent = running ? `■ ${Math.floor(running.progress)}%`
    : total && total.measured < total.videos ? t("Estimate more exactly") : t("Estimate savings");
  btn.classList.toggle("btn-danger", !!running);
  btn.hidden = !running && !!total && total.measured === total.videos;
  btn.disabled = !running && (!!state.testing || queueBusy() || !state.hw);
  btn.title = running ? t("Cancel. What was measured so far is kept.")
    : queueBusy() ? t("Test encodes are available when the queue is idle")
    : t("Encodes short pieces of up to 12 videos with the current settings and works out the others. This takes a while.");

  const less = total && total.before - total.after;
  $("savingsText").innerHTML = total
    ? `<b class="${less < 0 ? "grew" : "saved"}">${esc(less < 0 ? t("about {size} more", { size: fmtBytes(-less) }) : t("about {size} less", { size: fmtBytes(less) }))}</b>` +
      ` (${fmtChange(total.before, total.after)}) · ${esc(t("takes about {time}", { time: fmtDuration(total.secs) }))}`
    : "";
  const grow = sources.filter((s) => s.measured && s.measured.size > s.media.size_bytes);
  const notes = [];
  if (running) notes.push(t("Measuring video {n} of {total}", { n: Math.min(running.done + 1, running.of), total: running.of }));
  else if (total && total.measured < total.videos) notes.push(t("{n} of {total} videos measured", { n: total.measured, total: total.videos }));
  if (grow.length) notes.push(tn(grow.length, "{n} video would get larger", "{n} videos would get larger"));
  $("savingsNote").textContent = notes.join(" · ");
  $("savingsInfo").title = total ? [
    t("{before} now, about {after} afterwards", { before: fmtBytes(total.before), after: fmtBytes(total.after) }),
    t("The originals are kept, so the space is only free once they are deleted."),
    ...grow.map((s) => t("Would get larger: {name}", { name: basename(s.media.path) })),
  ].join("\n") : "";
}

async function measureSavings() {
  if (state.testing) return state.testing.savings && invoke("cancel_test").catch((e) => fail(e));
  state.testing = { savings: { done: 0, of: 0, progress: 0 } };
  renderSources();
  try {
    await saving; // the backend reads the size limit and the encoder from the saved settings
    const sources = savingsSources();
    const keys = new Map(sources.map(({ media }) => [media.path, savingsKey(state.sources.get(media.path))]));
    state.testing.savings.of = sources.length;
    state.testing.savings.keys = keys;
    const errors = await invoke("measure_savings", {
      sources, preset: state.config.preset, advanced: isAdvanced() ? state.adv : null,
    });
    if (errors.length) fail(errors[0], N("Not every video could be measured: {error}"));
  } catch (e) {
    fail(e, N("Test encode failed: {error}"));
  } finally {
    state.testing = null;
    renderSources();
  }
}

function onSavings(p) {
  const running = state.testing?.savings;
  if (!running) return;
  Object.assign(running, { done: p.done, of: p.of, progress: p.progress });
  const s = state.sources.get(p.path);
  // Kept under the settings it was made with, which may have changed meanwhile.
  if (p.measured && s) s.savings = { ...s.savings, [running.keys.get(p.path)]: p.measured };
  renderSavings();
}

// ── Queue ──────────────────────────────────────────────
/** What comes before an encode with captions. */
const STEPS = { sound: N("reading the sound for the captions"), captions: N("writing the captions") };

function jobTelemetry(j) {
  if (j.status === "failed") return `<span class="err" title="${esc(j.detail || "")}">${esc(j.error ? tb(j.error) : t("Failed"))}</span>`;
  if (j.status === "queued") {
    const e = j.edit ?? {};
    const edits = `${e.crop ? ` · ${t("cropped")}` : ""}${e.start != null || e.end != null ? ` · ${t("trimmed")}` : ""}`;
    const wait = `<span>${t("waiting")} · ${esc(presetName(j.preset))}${edits}${j.captions ? ` · ${t("captions")}` : ""}</span>`;
    return j.missing ? `<span class="err" title="${esc(j.input)}">${t("source not found")}</span>${wait}` : wait;
  }
  if (j.status === "cancelled") return `<span>${t("cancelled")}</span>`;
  if (j.status === "done") {
    const size = j.input_size && j.output_size
      ? `<span>${t("SIZE")} <b>${fmtBytes(j.input_size)} → ${fmtBytes(j.output_size)}</b></span>${changeTag(j.input_size, j.output_size)}`
      : `<span class="pct"><b>100%</b></span>`;
    const over = j.over ? `<span class="err">${t("larger than {mb} MB", { mb: decimal(String(j.fit_mb)) })}</span>` : "";
    const captions = !j.caption_note ? "" : j.caption_failed
      ? `<span class="err" title="${esc(tb(j.caption_note))}">${esc(t("no captions: {error}", { error: tb(j.caption_note) }))}</span>`
      : `<span>${esc(t("captions: {error}", { error: tb(j.caption_note) }))}</span>`;
    return `${over}${captions}${size}<span title="${esc(j.output || "")}">→ ${esc(j.output || "")}</span>`;
  }
  if (j.step) return `<span class="pct"><b>${j.step.progress.toFixed(0)}%</b></span><span>${t(STEPS[j.step.phase])}</span>`;
  if (j.paused) return `<span class="pct"><b>${decimal(j.progress.toFixed(1))}%</b></span><span>${esc(j.encoder || "")}</span>`;
  return `
    <span class="pct"><b>${decimal(j.progress.toFixed(1))}%</b></span>
    <span>FPS <b>${decimal(j.fps.toFixed(1))}</b></span>
    <span>${t("AVG")} <b>${decimal(j.avg_fps.toFixed(1))}</b></span>
    <span>${t("ETA")} <b>${fmtDuration(j.eta_secs)}</b></span>
    <span>${esc(j.encoder || "")}${j.phase && j.phase !== "encoding" ? ` · ${esc(t(PHASES[j.phase] ?? j.phase))}` : ""}</span>`;
}
/** Total space saved by the finished jobs in the list, e.g. " · saved 1.2 GB (−60%)". */
function savedSummary() {
  const done = state.jobs.filter((j) => j.status === "done" && j.input_size && j.output_size);
  const before = done.reduce((n, j) => n + j.input_size, 0);
  const after = done.reduce((n, j) => n + j.output_size, 0);
  if (!done.length || before === after) return "";
  const values = { size: fmtBytes(Math.abs(before - after)), change: fmtChange(before, after) };
  return ` · ${after < before ? t("saved {size} ({change})", values) : t("grew {size} ({change})", values)}`;
}
const presetName = (id) =>
  id === "advanced" ? t("Advanced") : tb(state.presets.find((p) => p.id === id)?.name ?? id);

function renderQueue() {
  const list = $("queueList");
  if (!state.jobs.length) {
    list.innerHTML = `<li class="empty micro">${t("Nothing queued yet. Add videos and press Encode.")}</li>`;
  } else {
    // Reuse rows so the progress bar animates smoothly.
    const existing = new Map([...list.querySelectorAll("li.job")].map((li) => [li.dataset.id, li]));
    list.querySelector(".empty")?.remove();
    state.jobs.forEach((j, idx) => {
      let li = existing.get(j.id);
      existing.delete(j.id);
      if (!li) {
        li = document.createElement("li");
        li.dataset.id = j.id;
        li.innerHTML = `
          <div class="head"><div class="name"></div><span class="status"></span></div>
          <div class="bar"><span></span></div>
          <div class="telemetry"></div>
          <div class="side">
            <button class="btn btn-ghost small send" hidden></button>
            <button class="btn btn-ghost small report" title="${t("Copies what helps to track down the error. Nothing is sent.")}">${t("Copy report")}</button>
            <button class="btn btn-ghost small log advanced-only" title="${t("Everything HandBrake wrote about this file")}">${t("Log")}</button>
            <button class="btn btn-ghost icon-btn move" data-move="up" title="${t("Move up (Shift: to the front)")}">▲</button>
            <button class="btn btn-ghost icon-btn move" data-move="down" title="${t("Move down (Shift: to the back)")}">▼</button>
            <button class="btn icon-btn act"></button>
          </div>`;
        li.querySelectorAll(".move").forEach((b) =>
          b.addEventListener("click", (e) =>
            invoke("move_job", { id: j.id, up: b.dataset.move === "up", toEnd: e.shiftKey }).catch((err) => fail(err))));
        li.querySelector(".report").addEventListener("click", (e) => copyReport(e.target, "", j.id));
        li.querySelector(".log").addEventListener("click", () => openLog(j.id));
        li.querySelector(".act").addEventListener("click", () => {
          const job = state.jobs.find((x) => x.id === j.id);
          if (!job) return;
          const active = job.status === "queued" || job.status === "running";
          invoke(active ? "cancel_job" : "remove_job", { id: j.id }).catch((e) => fail(e));
        });
      }
      updateJobRow(li, j);
      if (list.children[idx] !== li) list.insertBefore(li, list.children[idx] || null);
    });
    existing.forEach((li) => li.remove());
  }
  const counts = state.jobs.reduce((a, j) => ((a[j.status] = (a[j.status] || 0) + 1), a), {});
  const active = (counts.queued || 0) + (counts.running || 0);
  $("queueStats").textContent = state.jobs.length
    ? `${counts.done || 0}/${state.jobs.length}${counts.failed ? ` · ${t("{n} failed", { n: counts.failed })}` : ""}${savedSummary()}`
    : "";
  $("queueStats").title = $("queueStats").textContent;
  $("cancelAll").disabled = active === 0;
  $("clearFinished").disabled = state.jobs.length === active;
  renderHold(active > 0);
  renderTestButtons();
}

/** Why nothing moves, and the way to go on. */
function renderHold(active) {
  const { reason, carry_on } = state.hold;
  const restored = reason === "restored";
  const waiting = state.jobs.filter((j) => j.status === "queued").length;
  // A file that is being scanned or is nearly done carries on for a moment.
  const finishing = reason && state.jobs.some((j) => j.status === "running" && !j.paused);
  const text = {
    restored: tn(waiting, "{n} file is left from last time. Press Start to go on.", "{n} files are left from last time. Press Start to go on."),
    user: finishing ? t("Pausing, or finishing the current file") : t("Paused by you"),
    battery: t("On battery, waiting for mains power") + (finishing ? ` · ${t("current file is about to pause or finish")}` : ""),
  }[reason] ?? (carry_on ? t("On battery, encoding anyway until mains power is back") : "");
  $("holdNotice").hidden = !active || !text;
  $("holdText").textContent = text;
  $("holdStart").hidden = !restored;
  $("holdStart").disabled = !!state.testing || !state.hw;
  $("holdContinue").hidden = reason !== "battery";
  $("pauseQueue").disabled = !active || restored;
  $("pauseQueue").textContent = reason === "user" ? t("Resume") : t("Pause");
  $("pauseQueue").title = reason === "user" ? t("Go on with the queue")
    : t("Pause the running encode and start no other until you resume");
}

// ── Fit under a size ───────────────────────────────────
let fitSeq = 0, fitCustom = false;
const fmtMb = (bytes) => `${decimal(String(Math.ceil(bytes / 1e5) / 10))} MB`;

function renderFit() {
  const mb = state.config.fit_mb;
  const listed = mb == null ? "" : String(mb);
  const custom = fitCustom || ![...$("fitPick").options].some((o) => o.value === listed);
  $("fitPick").value = custom ? "custom" : listed;
  $("fitCustom").hidden = !custom;
  if (document.activeElement !== $("fitMb")) $("fitMb").value = mb ?? "";
}

/** Says before the encode which videos will look poor or cannot be made that small. */
async function checkFit() {
  const seq = ++fitSeq;
  const mb = state.config.fit_mb;
  const sources = [...state.sources.values()].filter((s) => s.status === "ready");
  const plans = mb && sources.length
    ? await invoke("check_fit", {
        sources: sources.map((s) => ({ media: s.info, edit: s.edit ?? null })),
        preset: state.config.preset,
        advanced: isAdvanced() ? state.adv : null,
      }).catch(() => [])
    : [];
  if (seq !== fitSeq) return;
  const bad = [];
  plans.forEach((r, i) => {
    const name = basename(sources[i].path), p = r.Ok;
    if (r.Err) bad.push([2, name, tb(r.Err)]);
    else if (p.verdict === "impossible") bad.push([2, name, t("too long for {mb} MB, needs at least {least}", { mb: decimal(String(mb)), least: fmtMb(p.least) })]);
    else if (p.verdict === "poor" && !p.roomy) bad.push([1, name, t("poor quality at {mb} MB ({side}p). Trim it or allow more.", { mb: decimal(String(mb)), side: p.side })]);
  });
  bad.sort((a, b) => b[0] - a[0]);
  const el = $("fitWarn");
  el.hidden = !bad.length;
  if (!bad.length) return;
  const [, name, text] = bad[0];
  el.textContent = (sources.length > 1 ? `${name}: ${text}` : text[0].toUpperCase() + text.slice(1)) +
    (bad.length > 1 ? ` · ${t("{n} more", { n: bad.length - 1 })}` : "");
  el.title = bad.map(([, n, t]) => `${n}: ${t}`).join("\n");
}

// ── Captions ───────────────────────────────────────────
const speechModel = (id) => state.captions.models.find((m) => m.id === id);
const modelSize = (m) => `${Math.round(m.size / 1e6)} MB`;
const saveCaptions = (patch) => saveConfig({ captions: { ...state.config.captions, ...patch } });

function renderCaptions() {
  const info = state.captions, c = state.config.captions;
  if (!info) return;
  const adv = isAdvanced();
  // On without its model, e.g. because the cache was emptied: ask again.
  if (c.enabled && !info.problem && !state.model && !speechModel(c.model).installed) state.model = { id: c.model, on: true };

  const on = $("captionsOn");
  on.checked = c.enabled;
  on.disabled = !!info.problem && !c.enabled;
  on.closest("label").title = tb(info.problem);
  const main = [["", t("Automatic")], ["de", t("German")], ["en", t("English|speech")]];
  const more = info.languages.filter(([code]) => (adv ? !main.some(([m]) => m === code) : code === c.language && !main.some(([m]) => m === code)));
  setOptions($("captionLang"), [...main, ...more.map(([code, name]) => [code, languageName(code, name)]).sort((a, b) => a[1].localeCompare(b[1]))], c.language);
  $("captionLang").disabled = !c.enabled;

  setOptions($("captionModel"), info.models.map((m) => [m.id, m.installed ? tb(m.name) : t("{model} · {size} to download", { model: tb(m.name), size: modelSize(m) })]), c.model);
  $("captionTranslate").checked = c.translate;
  $("captionTranslate").disabled = !speechModel(c.model).translates;
  $("captionTranslate").closest("label").title = speechModel(c.model).translates ? "" : t("This speech model cannot translate");
  $("captionBurn").checked = c.burn;

  const ask = state.model;
  $("captionAsk").hidden = !ask;
  if (!ask) return;
  const m = speechModel(ask.id), busy = ask.bytes != null;
  $("captionAskText").textContent = busy
    ? t("Downloading the speech model… {n}%", { n: Math.floor((ask.bytes / m.size) * 100) })
    : t("Needs a one-time download ({size}).", { size: modelSize(m) });
  $("captionLoad").hidden = busy;
  $("captionStop").textContent = busy ? t("Cancel") : t("Not now");
}

/** Uses a speech model, or asks first if it has to be downloaded. */
function chooseModel(id, on) {
  if (state.model?.bytes != null) return renderCaptions(); // one at a time
  state.model = speechModel(id).installed ? null : { id, on };
  if (state.model) return renderCaptions();
  saveModel(id, on);
}
const saveModel = (id, on) =>
  saveCaptions({ model: id, enabled: on || state.config.captions.enabled, translate: state.config.captions.translate && speechModel(id).translates });

async function downloadModel() {
  const ask = state.model;
  ask.bytes = 0;
  renderCaptions();
  try {
    const done = await invoke("download_model", { id: ask.id });
    state.captions = await invoke("caption_info");
    state.model = null;
    if (done) await saveModel(ask.id, ask.on);
    else await declineModel(ask);
  } catch (e) {
    delete ask.bytes; // ask again; the next try goes on from here
    fail(e);
  }
  renderCaptions();
}

/** Without its model the option goes off again. */
function declineModel(ask) {
  state.model = null;
  const c = state.config.captions;
  if (c.enabled && !speechModel(c.model).installed) return saveCaptions({ enabled: false });
  renderCaptions();
}

// ── Disk space ─────────────────────────────────────────
const SPACE_POLL = 5000;
let spaceTimer, spaceSeq = 0;
function scheduleSpace(delay = 200) {
  clearTimeout(spaceTimer);
  spaceTimer = setTimeout(checkSpace, delay);
}

/** Warns about drives that will probably fill up. Never keeps anything from starting. */
async function checkSpace() {
  const seq = ++spaceSeq;
  const sources = [...state.sources.values()].filter((s) => s.status === "ready");
  const active = state.jobs.some((j) => j.status === "queued" || j.status === "running");
  let res = null;
  if (sources.length || active) {
    res = await invoke("disk_space", {
      sources: sources.map((s) => ({ path: s.path, duration_secs: s.info.duration_secs, edit: s.edit ?? null })),
      advanced: isAdvanced() ? state.adv : null,
    }).catch(() => null);
  }
  if (seq !== spaceSeq) return; // a newer check superseded this one
  showSpace("queueSpace", t("Drive may run full"), res?.queue);
  showSpace("sourceSpace", t("May not fit on the drive"), res?.with_sources);
  if (sources.length || active) scheduleSpace(SPACE_POLL);
}

function showSpace(id, lead, drives = []) {
  const el = $(id);
  const amounts = (d) => t("about {needed} needed, {free} free", { needed: fmtBytes(d.needed), free: d.free ? fmtBytes(d.free) : t("nothing") });
  el.hidden = !drives.length;
  if (!drives.length) return;
  el.textContent = `${lead}: ${amounts(drives[0])} (${t("estimate")})` +
    (drives.length > 1 ? ` · ${tn(drives.length - 1, "{n} more drive", "{n} more drives")}` : "");
  el.title = [
    ...drives.map((d) => `${d.dir}: ${amounts(d)}`),
    t("Estimated from bitrate and length, or from the size of the sources. Queued files are included. Encoding goes on either way."),
  ].join("\n");
}

const PHASES = { scanning: N("scanning"), searching: N("searching"), muxing: N("muxing") };
const STATUS = {
  queued: N("queued"), running: N("running"), done: N("done"), failed: N("failed"), cancelled: N("cancelled"), paused: N("paused"),
};
function updateJobRow(li, j) {
  if (j.status === "done" && !li.classList.contains("done")) showTargets(li, j.id);
  li.className = `job ${j.status}${j.paused ? " paused" : ""}`;
  li.querySelector(".name").textContent = j.name;
  li.querySelector(".name").title = j.input;
  li.querySelector(".status").textContent = t(STATUS[j.paused ? "paused" : j.status]);
  li.querySelector(".bar > span").style.width = `${j.status === "done" ? 100 : j.step ? j.step.progress : j.progress}%`;
  li.querySelector(".telemetry").innerHTML = jobTelemetry(j);
  const waiting = state.jobs.filter((x) => x.status === "queued");
  const at = waiting.findIndex((x) => x.id === j.id);
  li.querySelector('[data-move="up"]').disabled = at <= 0;
  li.querySelector('[data-move="down"]').disabled = at === waiting.length - 1;
  li.querySelector(".report").hidden = j.status !== "failed";
  li.querySelector(".log").hidden = !j.output;
  li.classList.toggle("movable", at >= 0 && waiting.length > 1);
  const btn = li.querySelector(".act");
  const active = j.status === "queued" || j.status === "running";
  btn.textContent = active ? "■" : "×";
  btn.title = active ? t("Cancel") : t("Remove from list");
  btn.classList.toggle("btn-danger", active);
  btn.classList.toggle("btn-ghost", !active);
}

// ── Send to another app ────────────────────────────────
/** Shows "Send to" on a finished job if one of the other apps can open it. */
async function showTargets(li, id) {
  const targets = await invoke("send_targets", { id }).catch(() => []);
  const btn = li.querySelector(".send");
  btn.hidden = !targets?.length;
  if (btn.hidden) return;
  btn.textContent = targets.length === 1 ? t("Send to {app}", { app: targets[0].name }) : t("Send to…");
  btn.onclick = () => {
    if (targets.length === 1) return sendTo(id, targets[0].id);
    const menu = $("sendMenu");
    menu.innerHTML = "";
    for (const app of targets) {
      const b = document.createElement("button");
      b.className = "btn btn-ghost";
      b.textContent = app.name;
      b.onclick = () => { menu.hidden = true; sendTo(id, app.id); };
      menu.append(b);
    }
    menu.hidden = false;
    const at = btn.getBoundingClientRect();
    menu.style.top = `${Math.min(at.bottom + 4, innerHeight - menu.offsetHeight - 8)}px`;
    menu.style.left = `${at.right - menu.offsetWidth}px`;
    menu.firstChild.focus();
  };
}
const sendTo = (id, target) => invoke("send_to", { id, target }).catch(fail);

// ── When finished ──────────────────────────────────────
let audio;
/** Webviews only let a page make sound that a click has allowed once. */
function allowSound() {
  if (audio || !state.config?.when_finished.sound) return;
  audio = new AudioContext();
  audio.resume().then(() => audio.suspend());
}

/** Two soft notes, made here so that no sound file is needed. */
async function playDone() {
  audio ??= new AudioContext();
  await audio.resume();
  [[660, 0], [880, 0.18]].forEach(([freq, at]) => {
    const tone = audio.createOscillator(), vol = audio.createGain();
    const t = audio.currentTime + at;
    tone.frequency.value = freq;
    vol.gain.setValueAtTime(0, t);
    vol.gain.linearRampToValueAtTime(0.25, t + 0.02);
    vol.gain.exponentialRampToValueAtTime(0.001, t + 0.6);
    tone.connect(vol).connect(audio.destination);
    tone.start(t);
    tone.stop(t + 0.65);
  });
  setTimeout(() => audio.suspend(), 1500);
}

function renderFinish() {
  const f = state.config.when_finished;
  document.querySelectorAll("[data-finish]").forEach((el) => (el.checked = f[el.dataset.finish]));
  // Out of the way in Simple, but never active without being seen.
  $("whenFinished").classList.toggle("advanced-only", !Object.values(f).some(Boolean));
}

function renderSleep(left) {
  const was = $("sleepView").hidden;
  $("sleepView").hidden = left == null;
  $("sleepLeft").textContent = left ?? "";
  if (was && left != null) $("sleepCancel").focus();
}

// ── Log of one encode ──────────────────────────────────
let logTimer;
async function openLog(id) {
  const job = state.jobs.find((j) => j.id === id);
  $("logName").textContent = job?.name ?? "";
  $("logText").textContent = "";
  $("logView").hidden = false;
  $("logView").focus();
  const refresh = async () => {
    const text = await invoke("job_log", { id }).catch(() => null);
    if ($("logView").hidden || logTimer !== timer) return;
    const box = $("logText");
    const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 20;
    if (box.textContent !== text) box.textContent = text || t("Nothing was written.");
    if (atEnd) box.scrollTop = box.scrollHeight;
  };
  clearInterval(logTimer);
  const timer = (logTimer = setInterval(() => {
    if (state.jobs.some((j) => j.id === id && j.status === "running")) refresh();
  }, 1000));
  refresh();
}
function closeLog() {
  clearInterval(logTimer);
  $("logView").hidden = true;
}

function onProgress(p) {
  const j = state.jobs.find((x) => x.id === p.id);
  if (!j) return;
  const wasPaused = j.paused;
  j.phase = p.phase;
  j.paused = p.phase === "paused";
  if (p.phase in STEPS) j.step = { phase: p.phase, progress: p.progress };
  else if (!j.paused) j.step = null;
  if (p.phase === "encoding") {
    Object.assign(j, { progress: p.progress, fps: p.fps, avg_fps: p.avg_fps, eta_secs: p.eta_secs });
  }
  const li = document.querySelector(`li.job[data-id="${CSS.escape(p.id)}"]`);
  if (li) updateJobRow(li, j);
  if (j.paused !== wasPaused) renderHold(true);
}

async function startEncode() {
  const paths = [...state.sources.values()].filter((s) => s.status === "ready").map((s) => s.path);
  if (!paths.length) return;
  try {
    state.jobs = await invoke("enqueue", {
      paths,
      preset: state.config.preset,
      advanced: isAdvanced() ? state.adv : null,
      durations: Object.fromEntries(paths.map((p) => [p, state.sources.get(p).info.duration_secs])),
      edits: Object.fromEntries(paths.filter((p) => state.sources.get(p).edit).map((p) => [p, state.sources.get(p).edit])),
    });
    dropSources(paths);
    renderSources();
    renderQueue();
  } catch (e) {
    fail(e);
  }
}

// ── Drag & drop (Tauri delivers native paths via webview events) ──
async function setupDragDrop() {
  const dz = $("dropzone");
  await listen("tauri://drag-enter", () => dz.classList.add("over"));
  await listen("tauri://drag-over", () => dz.classList.add("over"));
  await listen("tauri://drag-leave", () => dz.classList.remove("over"));
  await listen("tauri://drag-drop", (e) => {
    dz.classList.remove("over");
    const paths = e.payload?.paths ?? [];
    if (paths.length) addPaths(paths);
  });
  // Stop the webview from navigating to a dropped file if native handling is off.
  ["dragover", "drop"].forEach((t) => window.addEventListener(t, (e) => e.preventDefault()));
}

// ── Wire up ────────────────────────────────────────────
async function pickSources(folder) {
  try {
    const files = await invoke("pick_sources", { folder, title: folder ? t("Add a folder of videos") : t("Add videos") });
    if (files.length) addPaths(files);
    else if (folder) toast(t("No supported video files in that folder."));
  } catch (e) {
    fail(e);
  }
}

/** The answer of GitHub, asked for once. */
let newest;

/** Shows a button when there is a newer version. */
async function lookForUpdate() {
  if (state.config.update_notice) newest ??= invoke("newer_version").catch(() => null);
  const found = await newest;
  const version = state.config.update_notice && found; // it may have been turned off meanwhile
  $("update").textContent = version ? t("Version {version} is available", { version }) : "";
  $("update").hidden = !version;
}

/** Shows everything in the language that was chosen, without losing the list of files. */
function applyLanguage() {
  setLanguage(state.config.language);
  $("language").value = state.config.language;
  invoke("set_texts", { texts: { paused: t("Paused"), videos: t("Videos"), presets: t("HandBrake presets"), subtitles: t("Subtitles") } }).catch(fail);
}

async function init() {
  // Listen first: the watch folder may already be at work.
  await listen("watch-status", (e) => {
    state.watch = e.payload;
    if (state.config) renderWatch();
  });
  await listen("watch-found", (e) => addWatched(e.payload));
  await listen("hold-updated", (e) => {
    state.hold = e.payload;
    renderQueue();
  });
  [state.config, state.presets, state.jobs, state.watch, state.hold] = await Promise.all([
    invoke("get_config"),
    invoke("list_presets"),
    invoke("get_queue"),
    invoke("get_watch_status"),
    invoke("get_hold"),
  ]);
  const info = await invoke("app_info");
  state.captions = await invoke("caption_info");
  $("update").onclick = () => invoke("open_download_page");
  $("updateNotice").checked = state.config.update_notice;
  $("updateNotice").onchange = async (e) => {
    await saveConfig({ update_notice: e.target.checked });
    lookForUpdate();
  };
  applyLanguage();
  lookForUpdate();
  $("language").onchange = async (e) => {
    if (!(await saveConfig({ language: e.target.value }))) return;
    applyLanguage();
    lookForUpdate();
    $("queueList").innerHTML = "";
    document.querySelectorAll("[data-label]").forEach((b) => delete b.dataset.label);
    renderQueue();
    checkSpace();
    renderUserPresets();
    loadPresetList();
    applyMode();
    renderSources();
    await detectHardware();
  };
  $("extList").title = info.video_exts.map((e) => e.toUpperCase()).join(" · ");

  renderSettings();
  renderSources();
  renderQueue();

  $("addFiles").onclick = () => pickSources(false);
  $("addFolder").onclick = () => pickSources(true);
  $("dropzone").onclick = () => pickSources(false);
  $("clearSources").onclick = () => { dropSources([...state.sources.keys()]); renderSources(); };
  // The path itself opens the folder window too, not only the button beside it.
  let picking = false;
  const pickFolder = async (from, title) => {
    if (picking) return null;
    picking = true;
    try { return await invoke("pick_folder", { from, title }); } catch (e) { fail(e); } finally { picking = false; }
  };
  $("pickOutput").onclick = $("outputDir").onclick = async () => {
    const dir = await pickFolder(state.config.output_dir ?? null, t("Output folder"));
    if (dir) saveConfig({ output_dir: dir });
  };
  $("resetOutput").onclick = () => saveConfig({ output_dir: null });

  $("watchPick").onclick = $("watchDir").onclick = async () => {
    const dir = await pickFolder(state.config.watch.dir ?? null, t("Watch folder"));
    if (dir) setWatch({ dir, enabled: true });
  };
  $("watchToggle").onclick = () => setWatch({ enabled: !state.config.watch.enabled });
  $("watchAuto").onchange = (e) => setWatch({ auto_start: e.target.checked });

  let suffixTimer;
  $("suffix").addEventListener("input", () => {
    renderSettings();
    clearTimeout(suffixTimer);
    suffixTimer = setTimeout(() => saveConfig({ suffix: $("suffix").value }), 400);
  });
  $("gpuNoticeOff").onclick = () => {
    $("gpuNotice").hidden = true;
    saveConfig({ gpu_notice_off: true });
  };
  $("gpuTry").onclick = () => {
    $("encoderOverride").value = linuxGpu();
    $("gpuNotice").hidden = true;
    saveConfig({ encoder_override: linuxGpu() });
  };
  $("encoderOverride").onchange = (e) => saveConfig({ encoder_override: e.target.value || null });
  $("startBtn").onclick = startEncode;
  $("savingsBtn").onclick = measureSavings;
  $("pauseQueue").onclick = () =>
    invoke("set_paused", { paused: state.hold.reason !== "user" }).catch((e) => fail(e));
  document.querySelectorAll("[data-finish]").forEach((el) => {
    el.onchange = () => saveConfig({ when_finished: { ...state.config.when_finished, [el.dataset.finish]: el.checked } });
  });
  $("fitPick").onchange = (e) => {
    const v = e.target.value;
    fitCustom = v === "custom";
    if (!fitCustom) return saveConfig({ fit_mb: v ? Number(v) : null });
    renderFit();
    $("fitMb").focus();
  };
  $("fitMb").onchange = (e) => {
    const mb = Number(e.target.value);
    if (mb >= 1) saveConfig({ fit_mb: mb });
    else e.target.value = state.config.fit_mb ?? "";
  };
  $("captionsOn").onchange = (e) => {
    if (e.target.checked) return chooseModel(state.config.captions.model, true);
    if (state.model && state.model.bytes == null) state.model = null;
    saveCaptions({ enabled: false });
  };
  $("captionLang").onchange = (e) => saveCaptions({ language: e.target.value || null });
  $("captionModel").onchange = (e) => chooseModel(e.target.value, false);
  $("captionTranslate").onchange = (e) => saveCaptions({ translate: e.target.checked });
  $("captionBurn").onchange = (e) => saveCaptions({ burn: e.target.checked });
  $("captionLoad").onclick = downloadModel;
  $("captionStop").onclick = () =>
    state.model?.bytes != null ? invoke("cancel_model_download").catch(fail) : declineModel(state.model);
  await listen("model-progress", ({ payload: [id, bytes] }) => {
    if (state.model?.id !== id || state.model.bytes == null) return;
    state.model.bytes = bytes;
    renderCaptions();
  });
  $("sleepCancel").onclick = () => { renderSleep(null); invoke("cancel_sleep").catch(fail); };
  await listen("queue-finished", (e) => e.payload && playDone());
  await listen("sleep-countdown", (e) => renderSleep(e.payload));
  await listen("app-error", (e) => fail(e.payload));
  document.addEventListener("click", allowSound);
  document.addEventListener("pointerdown", (e) => { if (!$("sendMenu").contains(e.target)) $("sendMenu").hidden = true; });
  document.addEventListener("keydown", (e) => { if (e.key === "Escape") $("sendMenu").hidden = true; });
  // Another app may have been installed meanwhile.
  window.addEventListener("focus", () =>
    document.querySelectorAll("li.job.done").forEach((li) => showTargets(li, li.dataset.id)));
  $("logClose").onclick = closeLog;
  $("logCopy").onclick = () => copyText($("logCopy"), $("logText").textContent);
  $("logView").addEventListener("keydown", (e) => e.key === "Escape" && closeLog());
  $("holdStart").onclick = () => invoke("start_queue").catch((e) => fail(e));
  $("holdContinue").onclick = () => invoke("continue_on_battery").catch((e) => fail(e));
  $("pauseOnBattery").onchange = (e) => saveConfig({ pause_on_battery: e.target.checked });
  $("cancelAll").onclick = () => invoke("cancel_all").catch((e) => fail(e));
  $("clearFinished").onclick = () => invoke("clear_finished").catch((e) => fail(e));

  await listen("queue-updated", (e) => {
    // Keep transient phase info the backend does not store.
    const old = new Map(state.jobs.map((j) => [j.id, j]));
    state.jobs = e.payload.map((j) => ({ ...j, phase: old.get(j.id)?.phase, step: j.status === "running" ? old.get(j.id)?.step : null }));
    renderQueue();
    scheduleSpace();
  });
  await listen("encode-progress", (e) => onProgress(e.payload));
  await listen("test-progress", (e) => {
    if (state.testing?.path !== e.payload.path) return;
    state.testing.progress = e.payload.progress;
    renderTestButtons();
  });
  await listen("savings-progress", (e) => onSavings(e.payload));
  await setupDragDrop();
  // Files opened with the app go the same way as dropped ones.
  const takeOpened = async () => {
    const paths = await invoke("take_opened");
    if (paths.length) addPaths(paths);
  };
  await listen("files-opened", takeOpened);
  takeOpened();

  await detectHardware();
  await initAdvanced();
  applyMode();
  renderSources();
}


// ════════════════════════════════════════════════════════
// Advanced Mode
// ════════════════════════════════════════════════════════

const AUDIO_CODECS = [
  ["av_aac", "AAC"],
  ["copy", N("Auto Passthru")],
  ["ac3", "AC3"],
  ["eac3", "E-AC3"],
  ["opus", "Opus"],
  ["flac24", "FLAC 24-bit"],
];
const AUDIO_BITRATES = [64, 96, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640];
const SAMPLERATES = ["auto", "22.05", "32", "44.1", "48", "88.2", "96"];

const advExt = () => ({ av_mkv: "mkv", av_webm: "webm" })[state.adv?.container] ?? "mp4";

/** Quality scale per encoder family (VideoToolbox and Media Foundation: higher is better). */
function qualityRange(enc = "") {
  if (/^(vt|mf)_/.test(enc)) return { min: 0, max: 100, step: 1, def: 58, hint: N("Quality: higher = better / larger") };
  if (/^(svt_av1|vp[89]|theora)/i.test(enc)) return { min: 0, max: 63, step: 1, def: 30, hint: N("CQ: lower = better / larger") };
  if (/^(mpeg[24])/.test(enc)) return { min: 1, max: 31, step: 1, def: 4, hint: N("QP: lower = better / larger") };
  if (/^(nvenc|qsv|vce|vaapi)_/.test(enc)) return { min: 0, max: 51, step: 1, def: 26, hint: N("CQ: lower = better / larger") };
  return { min: 0, max: 51, step: 0.5, def: 22, hint: N("RF: lower = better / larger (18–24 typical)") };
}

const ref = () => state.sources.get(state.refSource)?.info ?? null;

function syncRefSource() {
  const ready = [...state.sources.values()].filter((s) => s.status === "ready");
  if (!ready.some((s) => s.path === state.refSource)) state.refSource = ready[0]?.path ?? null;
  const sel = $("refSource");
  if (!sel) return;
  const prev = sel.value;
  sel.innerHTML = "";
  if (!ready.length) sel.append(new Option(t("No scanned source — add a file to pick tracks"), ""));
  ready.forEach((s) => sel.append(new Option(basename(s.path), s.path)));
  sel.value = state.refSource ?? "";
  sel.disabled = !ready.length;
  if (prev !== sel.value && isAdvanced() && state.adv) renderTracks();
}

// ── Mode switching ─────────────────────────────────────
function applyMode() {
  const adv = isAdvanced();
  document.body.classList.toggle("mode-advanced", adv);
  document.body.classList.toggle("mode-simple", !adv);
  $("modeSimple").classList.toggle("active", !adv);
  $("modeAdvanced").classList.toggle("active", adv);
  const dock = $("dock");
  (adv ? $("advancedDock") : $("simpleDock")).append(dock);
  dock.classList.add("placed");
  if (adv) renderAdvanced();
  renderSettings();
}

async function setMode(mode) {
  if (state.config.mode === mode) return;
  state.config.mode = mode;
  applyMode();
  saveConfig({ mode });
}

// ── Settings binding ───────────────────────────────────
let advSaveTimer;
function advChanged({ rerender = true } = {}) {
  if (rerender) renderAdvanced();
  else schedulePreview();
  renderSettings();
  clearTimeout(advSaveTimer);
  advSaveTimer = setTimeout(() => saveConfig({ advanced: state.adv }), 500);
}

function setAdv(key, value) {
  state.adv[key] = value;
  if (key === "encoder") onEncoderChanged();
  advChanged({ rerender: true });
}

function bindControls() {
  document.querySelectorAll(".workstation .seg[data-bind], .cmdbar .seg[data-bind]").forEach((seg) => {
    seg.querySelectorAll("button").forEach((b) =>
      b.addEventListener("click", () => setAdv(seg.dataset.bind, b.dataset.value)));
  });
  document.querySelectorAll("[data-bind]:not(.seg)").forEach((el) => {
    const key = el.dataset.bind;
    const isText = el.type === "text";
    el.addEventListener(isText ? "input" : "change", () => {
      let v = el.type === "checkbox" ? el.checked : el.value;
      if (el.type === "number") v = Math.max(0, parseInt(el.value || "0", 10));
      state.adv[key] = v;
      if (key === "encoder") onEncoderChanged();
      // Text fields keep focus: refresh only the preview while typing.
      advChanged({ rerender: !isText });
    });
  });
  document.querySelectorAll("[data-crop]").forEach((el) =>
    el.addEventListener("change", () => {
      state.adv.crop[+el.dataset.crop] = Math.max(0, parseInt(el.value || "0", 10));
      advChanged();
    }));
  const slider = $("qualitySlider");
  slider.addEventListener("input", () => {
    state.adv.quality = parseFloat(slider.value);
    $("qualityValue").textContent = decimal(fmtQ(state.adv.quality));
    advChanged({ rerender: false });
  });
  document.querySelectorAll(".tab").forEach((t) =>
    t.addEventListener("click", () => {
      showTab(t.dataset.tab);
      if (state.config.tab !== t.dataset.tab) saveConfig({ tab: t.dataset.tab });
    }));
  showTab(state.config.tab);
}

function showTab(name) {
  if (!document.querySelector(`.tab[data-tab="${CSS.escape(name)}"]`)) return;
  document.querySelectorAll(".tab").forEach((x) => x.classList.toggle("active", x.dataset.tab === name));
  document.querySelectorAll(".tab-page").forEach((p) => p.classList.toggle("active", p.dataset.page === name));
}
const fmtQ = (q) => (Number.isInteger(q) ? String(q) : q.toFixed(1));

function onEncoderChanged() {
  // Encoder-specific values do not carry over between encoders.
  Object.assign(state.adv, { encoder_preset: "", encoder_tune: "", encoder_profile: "", encoder_level: "" });
  const r = qualityRange(state.adv.encoder);
  if (state.adv.quality < r.min || state.adv.quality > r.max || r.max === 100 || qualityRange(prevEncoder).max === 100) {
    state.adv.quality = r.def;
  }
  prevEncoder = state.adv.encoder;
}
let prevEncoder = "";

// ── Rendering ──────────────────────────────────────────
function setOptions(sel, items, value, { emptyLabel } = {}) {
  sel.innerHTML = "";
  if (emptyLabel !== undefined) sel.append(new Option(emptyLabel, ""));
  for (const it of items) {
    const [v, label] = Array.isArray(it) ? it : [it, it];
    sel.append(new Option(label, v));
  }
  // Keep values a loaded preset set even when they're not in the list.
  if (value && ![...sel.options].some((o) => o.value === value)) sel.append(new Option(`${value} (${t("preset")})`, value));
  sel.value = value ?? "";
}

function renderAdvanced() {
  const a = state.adv;
  if (!a) return;
  document.querySelectorAll(".seg[data-bind]").forEach((seg) => {
    seg.querySelectorAll("button").forEach((b) => b.classList.toggle("active", a[seg.dataset.bind] === b.dataset.value));
  });
  document.querySelectorAll("[data-bind]:not(.seg)").forEach((el) => {
    if (el === document.activeElement && el.type === "text") return;
    const v = a[el.dataset.bind];
    if (el.type === "checkbox") el.checked = !!v;
    else if (el.tagName !== "SELECT" || [...el.options].some((o) => o.value === String(v))) el.value = v ?? "";
  });

  // Summary
  const opt = document.querySelector('[data-bind="optimize"]');
  opt.disabled = a.container !== "av_mp4";
  opt.closest("label").title = opt.disabled ? t("Web optimization only applies to MP4") : "";
  const bp = a.base_preset;
  $("basePresetInfo").innerHTML = bp
    ? `${t("Base preset {name} (<code>-Z</code>), overridden by the settings below.", { name: `<b>${esc(bp.name)}</b>${bp.import_file ? ` (${esc(basename(bp.import_file))})` : ""}` })} <a href="#" id="clearBase">${t("clear")}</a>`
    : t("No base preset. Settings below are used as-is.");
  $("clearBase")?.addEventListener("click", (e) => { e.preventDefault(); state.adv.base_preset = null; advChanged(); });

  // Dimensions
  document.querySelectorAll("[data-crop]").forEach((el) => {
    el.value = a.crop[+el.dataset.crop];
    el.disabled = a.crop_mode !== "custom";
  });
  document.querySelector('[data-bind="denoise_strength"]').disabled = a.denoise === "off";
  document.querySelector('[data-bind="sharpen_strength"]').disabled = a.sharpen === "off";

  // Video
  const hw = state.hw;
  if (hw) {
    const sel = $("advEncoder");
    sel.innerHTML = "";
    for (const [label, list] of [
      [t("Hardware"), hw.available_encoders.filter((e) => hw.hardware_encoders.includes(e))],
      [t("Software"), hw.available_encoders.filter((e) => !hw.hardware_encoders.includes(e))],
    ]) {
      if (!list.length) continue;
      const g = document.createElement("optgroup");
      g.label = label;
      list.forEach((e) => g.append(new Option(e === hw.h265_encoder || e === hw.h264_encoder ? `${e}  ★ ${t("detected")}` : e, e)));
      sel.append(g);
    }
    if (!hw.available_encoders.includes(a.encoder)) sel.append(new Option(`${a.encoder} (${t("not available")})`, a.encoder));
    sel.value = a.encoder;
  }
  $("advEncoder").closest(".group").querySelector(".hint")?.remove();
  if (hw && !hw.available_encoders.includes(a.encoder)) {
    const w = document.createElement("div");
    w.className = "micro mono hint warn";
    w.textContent = t("{encoder} is not compiled into this HandBrakeCLI. Pick another encoder.", { encoder: a.encoder });
    $("advEncoder").after(w);
  }
  const ws = document.querySelector(".workstation");
  ws.classList.toggle("rc-bitrate", a.rate_control === "bitrate");
  ws.classList.toggle("rc-quality", a.rate_control !== "bitrate");
  const r = qualityRange(a.encoder);
  const slider = $("qualitySlider");
  Object.assign(slider, { min: r.min, max: r.max, step: r.step });
  slider.value = a.quality;
  $("qualityValue").textContent = decimal(fmtQ(a.quality));
  $("qualityHint").textContent = `-q ${fmtQ(a.quality)} · ${t(r.hint)}`;
  renderEncoderOptions();
  const frSource = a.framerate === "source";
  document.querySelector('.seg[data-bind="framerate_mode"]').classList.toggle("disabled", frSource);

  renderTracks();
}

const encOptsCache = new Map();
async function renderEncoderOptions() {
  const enc = state.adv.encoder;
  let opts = encOptsCache.get(enc);
  if (!opts) {
    try {
      opts = await invoke("encoder_options", { encoder: enc });
    } catch {
      opts = { presets: [], tunes: [], profiles: [], levels: [] };
    }
    encOptsCache.set(enc, opts);
    if (state.adv.encoder !== enc) return;
  }
  document.querySelectorAll("select[data-opts]").forEach((sel) => {
    const list = opts[sel.dataset.opts] || [];
    setOptions(sel, list, state.adv[sel.dataset.bind], { emptyLabel: list.length ? t("default") : t("n/a") });
    sel.disabled = !list.length && !state.adv[sel.dataset.bind];
  });
}

// ── Audio & subtitle builder ──────────────────────────
function audioTrackOptions() {
  const info = ref();
  if (info?.audio_tracks.length) {
    return info.audio_tracks.map((t) => [String(t.index), `${t.index}: ${t.description}`]);
  }
  const max = Math.max(4, ...state.adv.audio.map((t) => t.track));
  return Array.from({ length: max }, (_, i) => [String(i + 1), t("Track {n}", { n: i + 1 })]);
}

function renderTracks() {
  const a = state.adv;
  const hw = state.hw;
  const codecs = AUDIO_CODECS.filter(([c]) => c === "av_aac" || !hw || hw.audio_encoders.includes(c));
  const mixdowns = hw?.mixdowns?.length ? hw.mixdowns : ["mono", "stereo", "dpl2", "5point1", "7point1"];

  const body = $("audioRows");
  body.innerHTML = "";
  if (!a.audio.length) {
    body.innerHTML = `<tr class="empty-row"><td colspan="6">${t("No audio")} (-a none)</td></tr>`;
  }
  a.audio.forEach((track, i) => {
    const tr = document.createElement("tr");
    tr.innerHTML = `<td><select data-k="track"></select></td><td><select data-k="encoder"></select></td>
      <td><select data-k="bitrate"></select></td><td><select data-k="mixdown"></select></td>
      <td><select data-k="samplerate"></select></td><td class="x"><button class="btn btn-ghost icon-btn" title="${t("Remove")}">×</button></td>`;
    const passthru = track.encoder.startsWith("copy") || track.encoder.startsWith("flac");
    setOptions(tr.querySelector('[data-k="track"]'), audioTrackOptions(), String(track.track));
    setOptions(tr.querySelector('[data-k="encoder"]'), codecs.map(([c, name]) => [c, t(name)]), track.encoder);
    setOptions(tr.querySelector('[data-k="bitrate"]'), AUDIO_BITRATES.map((b) => [String(b), `${b} kbps`]), String(track.bitrate));
    setOptions(tr.querySelector('[data-k="mixdown"]'), mixdowns, track.mixdown);
    setOptions(tr.querySelector('[data-k="samplerate"]'), SAMPLERATES.map((r) => [r, r === "auto" ? t("Auto") : `${r} kHz`]), track.samplerate);
    tr.querySelector('[data-k="bitrate"]').disabled = passthru;
    tr.querySelector('[data-k="mixdown"]').disabled = track.encoder.startsWith("copy");
    tr.querySelector('[data-k="samplerate"]').disabled = track.encoder.startsWith("copy");
    tr.querySelectorAll("select").forEach((sel) =>
      sel.addEventListener("change", () => {
        const k = sel.dataset.k;
        track[k] = k === "track" || k === "bitrate" ? parseInt(sel.value, 10) : sel.value;
        advChanged();
      }));
    tr.querySelector("button").addEventListener("click", () => { a.audio.splice(i, 1); advChanged(); });
    body.append(tr);
  });

  // Subtitles: every source track can be included; SRT imports follow.
  const subs = $("subRows");
  subs.innerHTML = "";
  const info = ref();
  const srcSubs = info?.subtitle_tracks ?? [];
  const picked = new Map(a.subtitles.map((s) => [s.track, s]));
  // Tracks chosen earlier that this reference file doesn't have stay visible.
  const rows = srcSubs.map((x) => ({ index: x.index, label: x.description || x.language || t("Track {n}", { n: x.index }) }));
  a.subtitles.forEach((s) => rows.some((r) => r.index === s.track) || rows.push({ index: s.track, label: t("Track {n}", { n: s.track }) }));
  rows.sort((x, y) => x.index - y.index);

  const burnName = "subBurn", defName = "subDefault";
  const radio = (name, checked, disabled) =>
    `<input type="radio" name="${name}" ${checked ? "checked" : ""} ${disabled ? "disabled" : ""}/>`;

  if (!rows.length && !a.srt_files.length) {
    subs.innerHTML = `<tr class="empty-row"><td colspan="5">${info ? t("Source has no subtitle tracks.") : t("Add a source to list its subtitle tracks.")} ${t("Import an .srt to add one.")}</td></tr>`;
  }
  for (const r of rows) {
    const s = picked.get(r.index);
    const tr = document.createElement("tr");
    tr.innerHTML = `<td class="c"><input type="checkbox" ${s ? "checked" : ""}/></td>
      <td class="name">${r.index}: ${esc(r.label)}</td>
      <td class="c">${radio(burnName, s?.burn, !s)}</td><td class="c">${radio(defName, s?.default, !s)}</td><td class="x"></td>`;
    const [inc, burn, def] = tr.querySelectorAll("input");
    inc.addEventListener("change", () => {
      if (inc.checked) a.subtitles.push({ track: r.index, burn: false, default: false });
      else a.subtitles = a.subtitles.filter((x) => x.track !== r.index);
      a.subtitles.sort((x, y) => x.track - y.track);
      advChanged();
    });
    burn.addEventListener("change", () => { clearFlag("burn"); s.burn = true; advChanged(); });
    def.addEventListener("change", () => { clearFlag("default"); s.default = true; advChanged(); });
    subs.append(tr);
  }
  a.srt_files.forEach((f, i) => {
    const tr = document.createElement("tr");
    tr.innerHTML = `<td class="c"><span class="badge">SRT</span></td>
      <td class="name" title="${esc(f.path)}">${esc(basename(f.path))} <span class="mono">--srt-file</span></td>
      <td class="c">${radio(burnName, f.burn)}</td><td class="c">${radio(defName, f.default)}</td>
      <td class="x"><button class="btn btn-ghost icon-btn" title="${t("Remove")}">×</button></td>`;
    const [burn, def] = tr.querySelectorAll("input");
    burn.addEventListener("change", () => { clearFlag("burn"); f.burn = true; advChanged(); });
    def.addEventListener("change", () => { clearFlag("default"); f.default = true; advChanged(); });
    tr.querySelector("button").addEventListener("click", () => { a.srt_files.splice(i, 1); advChanged(); });
    subs.append(tr);
  });
  if (rows.length || a.srt_files.length) {
    const anyBurn = a.subtitles.some((s) => s.burn) || a.srt_files.some((s) => s.burn);
    const anyDef = a.subtitles.some((s) => s.default) || a.srt_files.some((s) => s.default);
    const tr = document.createElement("tr");
    tr.innerHTML = `<td></td><td class="name"><span class="mono">${t("none")}</span></td>
      <td class="c">${radio(burnName, !anyBurn)}</td><td class="c">${radio(defName, !anyDef)}</td><td></td>`;
    const [burn, def] = tr.querySelectorAll("input");
    burn.addEventListener("change", () => { clearFlag("burn"); advChanged(); });
    def.addEventListener("change", () => { clearFlag("default"); advChanged(); });
    subs.append(tr);
  }
}

function clearFlag(flag) {
  state.adv.subtitles.forEach((s) => (s[flag] = false));
  state.adv.srt_files.forEach((s) => (s[flag] = false));
}

// ── HandBrake presets ──────────────────────────────────
let imported = null; // { file, presets }

async function loadPresetList() {
  const sel = $("hbPreset");
  let builtins = [];
  try {
    builtins = await invoke("list_hb_presets");
  } catch (e) {
    fail(e, N("Could not list HandBrake presets: {error}"));
  }
  sel.innerHTML = "";
  sel.append(new Option(t("Choose a HandBrake preset…"), ""));
  const add = (label, list, file) => {
    const groups = new Map();
    list.forEach((p) => {
      const key = `${label}${p.category}`;
      if (!groups.has(key)) {
        const g = document.createElement("optgroup");
        g.label = `${label}${p.category}`;
        groups.set(key, g);
        sel.append(g);
      }
      const o = new Option(p.name, JSON.stringify({ name: p.name, file }));
      o.title = p.detail;
      groups.get(key).append(o);
    });
  };
  if (imported) add(`${basename(imported.file)} › `, imported.presets, imported.file);
  add("", builtins, null);
}

async function loadSelectedPreset() {
  const v = $("hbPreset").value;
  if (!v) return toast(t("Choose a preset first."));
  const { name, file } = JSON.parse(v);
  const btn = $("loadPreset");
  btn.disabled = true;
  btn.textContent = t("Loading…");
  try {
    const next = await invoke("load_hb_preset", { name, importFile: file, current: state.adv });
    // Presets often use AAC names like ca_aac; keep them selectable.
    state.adv = next;
    prevEncoder = next.encoder;
    advChanged();
  } catch (e) {
    fail(e);
  } finally {
    btn.disabled = false;
    btn.textContent = t("Load");
  }
}

// ── My presets (saved Advanced settings) ───────────────
const userPresets = () => state.config.user_presets ?? [];

function renderUserPresets(selected = $("userPreset").value) {
  const list = userPresets();
  setOptions($("userPreset"), list.map((p) => p.name), list.some((p) => p.name === selected) ? selected : "", {
    emptyLabel: list.length ? t("Choose a saved preset…") : t("No saved presets yet"),
  });
  $("userPreset").disabled = !list.length;
  syncUserPresetButtons();
}

let deleteArmed = false, deleteTimer;
function syncUserPresetButtons() {
  deleteArmed = false;
  clearTimeout(deleteTimer);
  $("deleteUserPreset").textContent = t("Delete");
  $("loadUserPreset").disabled = $("deleteUserPreset").disabled = !$("userPreset").value;
  const name = $("userPresetName").value.trim();
  $("saveUserPreset").disabled = !name;
  $("saveUserPreset").textContent = userPresets().some((p) => p.name === name) ? t("Overwrite") : t("Save");
}

async function saveUserPreset() {
  const name = $("userPresetName").value.trim();
  if (!name) return;
  // Imported .srt files belong to one source, so they are not part of a preset.
  const entry = { name, settings: { ...structuredClone(state.adv), srt_files: [] } };
  const list = [...userPresets()];
  const i = list.findIndex((p) => p.name === name);
  if (i >= 0) list[i] = entry;
  else list.push(entry);
  if (!(await saveConfig({ user_presets: list }))) return;
  $("userPresetName").value = "";
  renderUserPresets(name);
}

function loadUserPreset() {
  const p = userPresets().find((x) => x.name === $("userPreset").value);
  if (!p) return;
  const next = structuredClone(p.settings);
  // Keep the imported .srt files; the preset wins where only one track may be burned in or default.
  next.srt_files = state.adv.srt_files.map((f) => ({
    ...f,
    burn: f.burn && !next.subtitles.some((s) => s.burn),
    default: f.default && !next.subtitles.some((s) => s.default),
  }));
  state.adv = next;
  prevEncoder = next.encoder;
  $("userPresetName").value = p.name;
  syncUserPresetButtons();
  advChanged();
}

async function deleteUserPreset() {
  if (!deleteArmed) {
    deleteArmed = true;
    $("deleteUserPreset").textContent = t("Confirm?");
    deleteTimer = setTimeout(syncUserPresetButtons, 3000);
    return;
  }
  const name = $("userPreset").value;
  await saveConfig({ user_presets: userPresets().filter((p) => p.name !== name) });
  renderUserPresets("");
}

// ── Live CLI preview ───────────────────────────────────
let previewTimer, previewSeq = 0;
function schedulePreview() {
  clearTimeout(previewTimer);
  previewTimer = setTimeout(updatePreview, 60);
}

async function updatePreview() {
  if (!state.config) return;
  checkFit();
  const seq = ++previewSeq;
  const input = state.refSource || [...state.sources.keys()][0] || null;
  let res;
  try {
    res = await invoke("preview_command", {
      input,
      preset: state.config.preset,
      advanced: isAdvanced() ? state.adv : null,
      edit: state.sources.get(input)?.edit ?? null,
      media: state.sources.get(input)?.info ?? null,
    });
  } catch (e) {
    res = { display: "", error: String(e) };
  }
  if (seq !== previewSeq) return; // a newer request superseded this one
  const el = $("cmdPreview");
  el.classList.toggle("error", !!res.error);
  el.closest(".cmdbar").classList.toggle("problem", !!res.error); // Simple shows the command only then
  el.textContent = res.error ? `⚠ ${tb(res.error)}` : res.display;
  $("copyCmd").disabled = !!res.error;
  $("extraFlags").classList.toggle("invalid", !!res.error && /extra|quote|backslash/.test(res.error));
  if (isAdvanced()) $("startBtn").disabled = !!res.error || !!state.testing || ![...state.sources.values()].some((s) => s.status === "ready");
}

// ── Init ───────────────────────────────────────────────
async function initAdvanced() {
  state.adv = state.config.advanced ?? (await invoke("default_advanced"));
  prevEncoder = state.adv.encoder;
  bindControls();

  $("modeSimple").onclick = () => setMode("simple");
  $("modeAdvanced").onclick = () => setMode("advanced");
  $("refSource").onchange = (e) => { state.refSource = e.target.value || null; renderTracks(); renderSettings(); };
  $("loadPreset").onclick = loadSelectedPreset;
  $("importPreset").onclick = async () => {
    try {
      const res = await invoke("import_preset_file", { title: t("Import a HandBrake preset") });
      if (!res) return;
      imported = res;
      await loadPresetList();
      const first = res.presets[0];
      $("hbPreset").value = JSON.stringify({ name: first.name, file: res.file });
      toast(tn(res.presets.length, "Imported {n} preset. Press Load to apply.", "Imported {n} presets. Press Load to apply."));
    } catch (e) {
      fail(e);
    }
  };
  $("addAudio").onclick = () => {
    const last = state.adv.audio.at(-1);
    state.adv.audio.push(last ? { ...last } : { track: 1, encoder: "av_aac", bitrate: 160, mixdown: "stereo", samplerate: "auto" });
    advChanged();
  };
  $("addAllAudio").onclick = () => {
    const info = ref();
    if (!info?.audio_tracks.length) return toast(t("Add and scan a source first."));
    const tmpl = state.adv.audio[0] ?? { encoder: "av_aac", bitrate: 160, mixdown: "stereo", samplerate: "auto" };
    state.adv.audio = info.audio_tracks.map((t) => ({ ...tmpl, track: t.index }));
    advChanged();
  };
  $("importSrt").onclick = async () => {
    const files = await invoke("pick_srt_files", { title: t("Import subtitles") }).catch((e) => (fail(e), []));
    files.forEach((path) => state.adv.srt_files.push({ path, burn: false, default: false }));
    if (files.length) advChanged();
  };
  $("userPreset").onchange = syncUserPresetButtons;
  $("userPresetName").addEventListener("input", syncUserPresetButtons);
  $("userPresetName").addEventListener("keydown", (e) => e.key === "Enter" && saveUserPreset());
  $("saveUserPreset").onclick = saveUserPreset;
  $("loadUserPreset").onclick = loadUserPreset;
  $("deleteUserPreset").onclick = deleteUserPreset;
  renderUserPresets();
  $("copyCmd").onclick = () => copyText($("copyCmd"), $("cmdPreview").textContent);
  loadPresetList();
}

init().catch((e) => fail(e, N("Startup failed: {error}")));

// Not part of init, so that quitting works whatever happens there.
{
  const agent = navigator.userAgent;
  const quit = () => invoke("quit").catch(fail);
  $("quit").hidden = !agent.includes("Linux");
  $("quit").onclick = quit;
  // macOS has Cmd+Q in its menu.
  if (!agent.includes("Mac")) {
    document.addEventListener("keydown", (e) => {
      if (!e.ctrlKey || e.altKey || e.shiftKey || e.key.toLowerCase() !== "q") return;
      e.preventDefault();
      quit();
    });
  }
}
