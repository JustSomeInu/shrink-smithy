"use strict";

// ════════════════════════════════════════════════════════
// Crop & trim: per-file crop and range, picked on real frames
// ════════════════════════════════════════════════════════
// Shares the globals of app.js. An edit is { crop, start, end } (SourceEdit in
// edit.rs); null means "as in the settings" or the start or end of the file.

const MIN_CROP_SIZE = 32; // pixels that must remain in each direction
const FRAME_CACHE = 60;

/** The open editor: { path, info, crop, start, end, at, frames }; null when closed. */
let ed = null;

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const frameSecs = () => (ed.info.fps > 0 ? 1 / ed.info.fps : 0.04);

/** hh:mm:ss.cc */
function fmtTime(s) {
  const c = Math.round(Math.max(0, s) * 100);
  return `${pad(Math.floor(c / 360000))}:${pad(Math.floor(c / 6000) % 60)}:${pad(Math.floor(c / 100) % 60)}${decimal(".")}${pad(c % 100)}`;
}
/** Seconds from "1:02:03.5", "2:03" or "3.5"; null if it is not a time. */
function parseTime(text) {
  const parts = text.trim().replace(",", ".").split(":");
  if (parts.length > 3 || !parts.every((p, i) => (i === parts.length - 1 ? /^\d+(\.\d*)?$/ : /^\d+$/).test(p))) return null;
  return parts.reduce((sum, p) => sum * 60 + parseFloat(p), 0);
}

const outputSize = (info, [t, b, l, r]) => `${info.width - l - r}×${info.height - t - b}`;

/** The crop the shared settings lead to for this source. */
function settingsCrop(info) {
  const a = isAdvanced() ? state.adv : null;
  if (a?.crop_mode === "none") return [0, 0, 0, 0];
  if (a?.crop_mode === "custom") return a.crop;
  return info.crop ?? [0, 0, 0, 0];
}

/** "00:00:05.00 → 00:00:20.00 · crop 1280×536" */
function editSummary(info, edit) {
  const parts = [];
  if (edit.start != null || edit.end != null) {
    parts.push(`${fmtTime(edit.start ?? 0)} → ${fmtTime(edit.end ?? info.duration_secs)}`);
  }
  if (edit.crop) parts.push(`${t("crop")} ${outputSize(info, edit.crop)}`);
  return parts.join(" · ");
}

// ── Open and close ─────────────────────────────────────
function openEditor(path) {
  const s = state.sources.get(path);
  if (!s?.info) return;
  const { crop = null, start = null, end = null } = s.edit ?? {};
  ed = { path, info: s.info, crop: crop && [...crop], start, end, at: start ?? 0, frames: new Map() };
  $("edName").textContent = $("edName").title = basename(path);
  $("edImg").removeAttribute("src");
  $("editor").hidden = false;
  document.querySelectorAll(".topbar, .layout").forEach((el) => (el.inert = true));
  $("editor").focus();
  layoutPicture();
  renderEditor();
  loadFrame(0);
}

function closeEditor() {
  if (!ed) return;
  ed = null;
  clearTimeout(frameTimer);
  invoke("cancel_frame").catch(() => {});
  $("editor").hidden = true;
  document.querySelectorAll(".topbar, .layout").forEach((el) => (el.inert = false));
}

function applyEditor() {
  const s = state.sources.get(ed.path);
  const { crop, start, end } = ed;
  if (s) s.edit = crop || start != null || end != null ? { crop, start, end } : undefined;
  closeEditor();
  renderSources();
}

// ── Frames ─────────────────────────────────────────────
let frameTimer;
/** Shows the frame at the playhead, after a pause so that scrubbing stays light. */
function loadFrame(delay = 150) {
  clearTimeout(frameTimer);
  const cur = ed;
  // The last moment of a file has no frame of its own any more.
  const at = clamp(cur.at, 0, Math.max(0, cur.info.duration_secs - 1.5 * frameSecs()));
  const key = at.toFixed(3);
  cur.wanted = key;
  const cached = cur.frames.get(key);
  if (cached) {
    invoke("cancel_frame").catch(() => {});
    return showFrame(cached);
  }
  $("edMsg").textContent = t("Loading frame…");
  $("edMsg").className = "ed-msg mono";
  frameTimer = setTimeout(async () => {
    let url, error;
    try {
      const bytes = new Uint8Array(await invoke("source_frame", { path: cur.path, at }));
      if (!bytes.length) return; // replaced by a newer request
      url = await toDataUrl(bytes);
      if (cur.frames.size >= FRAME_CACHE) cur.frames.delete(cur.frames.keys().next().value);
      cur.frames.set(key, url);
    } catch (e) {
      error = String(e);
    }
    if (ed !== cur || cur.wanted !== key) return;
    if (url) return showFrame(url);
    $("edMsg").textContent = t("No picture: {error}", { error: tb(error) });
    $("edMsg").title = error;
    $("edMsg").className = "ed-msg mono err";
  }, delay);
}

function toDataUrl(bytes) {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(r.result);
    r.onerror = () => reject(r.error);
    r.readAsDataURL(new Blob([bytes], { type: "image/webp" }));
  });
}

function showFrame(url) {
  $("edMsg").textContent = "";
  $("edImg").src = url; // its load event fits the picture into the stage
}

/** Fits the picture into the stage. The still has the display shape of the video. */
function layoutPicture() {
  if (!ed) return;
  const img = $("edImg"), stage = $("edStage");
  const w = img.naturalWidth || ed.info.width || 16, h = img.naturalHeight || ed.info.height || 9;
  const k = Math.min(stage.clientWidth / w, stage.clientHeight / h);
  $("edPic").style.width = `${Math.round(w * k)}px`;
  $("edPic").style.height = `${Math.round(h * k)}px`;
}

// ── Rendering ──────────────────────────────────────────
function renderEditor() {
  const { info, at } = ed;
  const dur = info.duration_secs;
  const start = ed.start ?? 0, end = ed.end ?? dur;
  const crop = ed.crop ?? settingsCrop(info);
  const pct = (v, total) => `${total ? (v / total) * 100 : 0}%`;

  const box = $("edCrop").style;
  box.top = pct(crop[0], info.height);
  box.bottom = pct(crop[1], info.height);
  box.left = pct(crop[2], info.width);
  box.right = pct(crop[3], info.width);
  $("edCrop").classList.toggle("own", !!ed.crop);
  document.querySelectorAll("[data-edcrop]").forEach((el) => {
    if (el !== document.activeElement) el.value = crop[+el.dataset.edcrop];
  });
  $("edSize").textContent = outputSize(info, crop);
  $("edCropFrom").textContent = ed.crop ? t("this file only") : t("from settings");
  $("edCropReset").disabled = !ed.crop;
  $("edCropNone").disabled = crop.every((c) => c === 0);

  $("edRange").style.left = pct(start, dur);
  $("edRange").style.right = pct(dur - end, dur);
  $("edHead").style.left = pct(at, dur);
  $("edTime").textContent = fmtTime(at);
  $("edLine").setAttribute("aria-valuenow", at.toFixed(2));
  $("edLine").setAttribute("aria-valuemax", dur.toFixed(2));
  $("edLine").setAttribute("aria-valuetext", fmtTime(at));
  if ($("edStart") !== document.activeElement) $("edStart").value = fmtTime(start);
  if ($("edEnd") !== document.activeElement) $("edEnd").value = fmtTime(end);
  $("edLength").textContent = fmtTime(end - start);
  $("edWhole").disabled = ed.start == null && ed.end == null;
}

// ── Changes ────────────────────────────────────────────
function seek(at, delay) {
  ed.at = clamp(at, 0, ed.info.duration_secs);
  renderEditor();
  loadFrame(delay);
}

/** Moves the start or end; the other one gives way if they would cross. */
function setBound(which, secs) {
  const dur = ed.info.duration_secs, gap = Math.max(0.1, frameSecs());
  let start = ed.start ?? 0, end = ed.end ?? dur;
  if (which === "start") {
    start = clamp(secs, 0, dur - gap);
    if (end - start < gap) end = dur;
  } else {
    end = clamp(secs, gap, dur);
    if (end - start < gap) start = 0;
  }
  ed.start = start > 0.001 ? start : null;
  ed.end = end < dur - 0.001 ? end : null;
  renderEditor();
}
const startHere = () => setBound("start", ed.at);
// The frame on screen is the last one that is kept.
const endHere = () => setBound("end", ed.at + frameSecs());

/** Sets one crop side in whole, even pixels, leaving a usable picture. */
function setCropSide(crop, side, px) {
  const total = side < 2 ? ed.info.height : ed.info.width;
  const other = crop[side ^ 1];
  crop[side] = clamp(Math.round(px / 2) * 2, 0, Math.max(0, total - other - MIN_CROP_SIZE));
}

function dragCrop(e) {
  if (e.button !== 0) return;
  e.preventDefault();
  const sides = e.target.dataset.sides; // e.g. "tl"; the box itself moves as a whole
  const from = [...(ed.crop ?? settingsCrop(ed.info))];
  const pic = $("edPic").getBoundingClientRect();
  const toX = ed.info.width / pic.width, toY = ed.info.height / pic.height;
  const box = $("edCrop");
  const move = (m) => {
    if (!ed) return;
    const dx = (m.clientX - e.clientX) * toX, dy = (m.clientY - e.clientY) * toY;
    if (!dx && !dy) return;
    const c = [...from];
    if (sides) {
      if (sides.includes("t")) setCropSide(c, 0, from[0] + dy);
      if (sides.includes("b")) setCropSide(c, 1, from[1] - dy);
      if (sides.includes("l")) setCropSide(c, 2, from[2] + dx);
      if (sides.includes("r")) setCropSide(c, 3, from[3] - dx);
    } else {
      const y = clamp(Math.round(dy / 2) * 2, -from[0], from[1]), x = clamp(Math.round(dx / 2) * 2, -from[2], from[3]);
      c[0] += y; c[1] -= y; c[2] += x; c[3] -= x;
    }
    ed.crop = c;
    renderEditor();
  };
  const stop = () => {
    box.removeEventListener("pointermove", move);
    box.removeEventListener("pointerup", stop);
    box.removeEventListener("pointercancel", stop);
  };
  box.setPointerCapture(e.pointerId);
  box.addEventListener("pointermove", move);
  box.addEventListener("pointerup", stop);
  box.addEventListener("pointercancel", stop);
}

function dragLine(e) {
  if (e.button !== 0) return;
  const line = $("edLine");
  const which = e.target.dataset.bound; // a range handle, or nothing for the playhead
  const move = (m) => {
    if (!ed) return;
    const r = line.getBoundingClientRect();
    const at = clamp((m.clientX - r.left) / r.width, 0, 1) * ed.info.duration_secs;
    if (which) setBound(which, at);
    seek(at);
  };
  const stop = () => {
    line.removeEventListener("pointermove", move);
    line.removeEventListener("pointerup", stop);
    line.removeEventListener("pointercancel", stop);
  };
  line.setPointerCapture(e.pointerId);
  line.addEventListener("pointermove", move);
  line.addEventListener("pointerup", stop);
  line.addEventListener("pointercancel", stop);
  if (!which) move(e);
}

function editorKey(e) {
  if (!ed) return;
  if (e.key === "Escape") return closeEditor();
  if (e.target.tagName === "INPUT" || e.ctrlKey || e.metaKey || e.altKey) return;
  const step = e.shiftKey ? 1 : frameSecs();
  if (e.key === "ArrowLeft") seek(ed.at - step);
  else if (e.key === "ArrowRight") seek(ed.at + step);
  else if (e.key === "Home") seek(0);
  else if (e.key === "End") seek(ed.info.duration_secs);
  else if (e.key.toLowerCase() === "i") startHere();
  else if (e.key.toLowerCase() === "o") endHere();
  else return;
  e.preventDefault();
}

// ── Wire up ────────────────────────────────────────────
$("edCancel").onclick = closeEditor;
$("edApply").onclick = applyEditor;
$("edImg").addEventListener("load", layoutPicture);
window.addEventListener("resize", layoutPicture);
document.addEventListener("keydown", editorKey);
$("edCrop").addEventListener("pointerdown", dragCrop);
$("edLine").addEventListener("pointerdown", dragLine);
document.querySelectorAll("[data-step]").forEach((b) =>
  b.addEventListener("click", () => seek(ed.at + (b.dataset.step === "-f" ? -frameSecs() : b.dataset.step === "+f" ? frameSecs() : +b.dataset.step))));
$("edStartHere").onclick = startHere;
$("edEndHere").onclick = endHere;
$("edWhole").onclick = () => { ed.start = ed.end = null; renderEditor(); };
$("edCropReset").onclick = () => { ed.crop = null; renderEditor(); };
$("edCropNone").onclick = () => { ed.crop = [0, 0, 0, 0]; renderEditor(); };
for (const [id, which] of [["edStart", "start"], ["edEnd", "end"]]) {
  $(id).addEventListener("change", (e) => {
    if (!ed) return;
    const secs = parseTime(e.target.value);
    e.target.blur();
    if (secs == null) renderEditor(); // back to the last valid time
    else {
      setBound(which, secs);
      seek(which === "start" ? ed.start ?? 0 : (ed.end ?? ed.info.duration_secs) - frameSecs());
    }
  });
}
document.querySelectorAll("[data-edcrop]").forEach((el) =>
  el.addEventListener("change", () => {
    if (!ed) return;
    const c = [...(ed.crop ?? settingsCrop(ed.info))];
    setCropSide(c, +el.dataset.edcrop, parseInt(el.value || "0", 10) || 0);
    ed.crop = c;
    renderEditor();
    el.value = c[+el.dataset.edcrop];
  }));
