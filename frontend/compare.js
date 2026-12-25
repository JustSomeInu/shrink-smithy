"use strict";

// ════════════════════════════════════════════════════════
// Compare: a test clip beside its source, the same frame with a divider
// ════════════════════════════════════════════════════════
// Shares the globals of app.js and editor.js.

const CMP_MOMENTS = 5;
/** Size in which two pictures are held against each other. */
const CMP_THUMB = [96, 54];

/** The open comparison: { source, test, fps, at, moments, split, full, x, y }; null when closed.
 *  A moment is { at, urls?: [original, result] }. */
let cmp = null;

/** The pictures `compare_frames` packed: 4 bytes length in front of each. */
function unpackPictures(buffer) {
  const view = new DataView(buffer), found = [];
  for (let i = 0; i + 4 <= view.byteLength;) {
    const len = view.getUint32(i, true);
    found.push(new Uint8Array(buffer, i + 4, len));
    i += 4 + len;
  }
  return found;
}

/** Index of the picture most like the first one; of equals the middle one. */
function closestPicture(wanted, candidates) {
  const middle = (candidates.length - 1) / 2;
  let best = -1, least = Infinity, away = Infinity;
  candidates.forEach((c, i) => {
    let sum = 0;
    for (let k = 0; k < wanted.length; k++) sum += Math.abs(wanted[k] - c[k]);
    const off = Math.abs(i - middle);
    if (sum < least || (sum === least && off < away)) [best, least, away] = [i, sum, off];
  });
  return best;
}

async function loadPicture(bytes) {
  const url = await toDataUrl(bytes);
  const img = new Image();
  img.src = url;
  await img.decode();
  const canvas = document.createElement("canvas");
  [canvas.width, canvas.height] = CMP_THUMB;
  const g = canvas.getContext("2d", { willReadFrequently: true });
  g.drawImage(img, 0, 0, ...CMP_THUMB);
  return { url, thumb: g.getImageData(0, 0, ...CMP_THUMB).data };
}

function openCompare(source, test) {
  const len = test.clip_secs;
  const moments = Array.from({ length: CMP_MOMENTS }, (_, i) => ({ at: (len * (i + 0.5)) / CMP_MOMENTS }));
  cmp = { source, test, fps: source.info.fps, at: Math.floor(CMP_MOMENTS / 2), moments, split: 0.5, full: false, x: 0, y: 0 };
  $("cmpName").textContent = $("cmpName").title = `${basename(source.path)} · ${test.title}`;
  const before = source.info.size_bytes;
  $("cmpSizes").innerHTML = `${before ? `${fmtBytes(before)} → ` : ""}<b>${t("about {size}", { size: fmtBytes(test.est_size) })}</b> ${before ? changeTag(before, test.est_size) : ""}`;
  $("cmpMoments").replaceChildren(...moments.map((m, i) => {
    const b = document.createElement("button");
    b.className = "btn mono";
    b.textContent = i + 1;
    b.title = t("Moment {n} of {total}", { n: i + 1, total: moments.length });
    b.onclick = () => goMoment(i);
    return b;
  }));
  $("cmpPic").hidden = true;
  $("compare").hidden = false;
  document.querySelectorAll(".topbar, .layout").forEach((el) => (el.inert = true));
  $("compare").focus();
  goMoment(cmp.at);
}

function closeCompare() {
  if (!cmp) return;
  cmp = null;
  invoke("cancel_frame").catch(() => {});
  $("cmpOld").removeAttribute("src");
  $("cmpNew").removeAttribute("src");
  $("compare").hidden = true;
  document.querySelectorAll(".topbar, .layout").forEach((el) => (el.inert = false));
}

function goMoment(i) {
  cmp.at = clamp(i, 0, cmp.moments.length - 1);
  [...$("cmpMoments").children].forEach((b, k) => {
    b.classList.toggle("on", k === cmp.at);
    b.setAttribute("aria-pressed", k === cmp.at);
  });
  $("cmpPrev").disabled = cmp.at === 0;
  $("cmpNext").disabled = cmp.at === cmp.moments.length - 1;
  loadMoment(cmp.moments[cmp.at]);
}

/** Fetches a moment and shows it if it is still the one looked at, then goes on with the next. */
async function loadMoment(m) {
  const cur = cmp;
  const wanted = () => cmp === cur && cur.moments[cur.at] === m;
  if (m.urls) showMoment(m);
  else {
    if (wanted()) cmpSay(t("Loading frame…"));
    try {
      const pictures = unpackPictures(await invoke("compare_frames", { id: cur.test.id, at: m.at, fps: cur.fps }));
      if (!pictures.length) return; // replaced by a newer request
      const [result, ...around] = await Promise.all(pictures.map(loadPicture));
      m.urls = [around[closestPicture(result.thumb, around.map((p) => p.thumb))].url, result.url];
    } catch (e) {
      if (wanted()) cmpSay(t("No picture: {error}", { error: tb(String(e)) }), true);
      return;
    }
    if (wanted()) showMoment(m);
  }
  if (cmp !== cur) return;
  // Get the others ready while this one is looked at. A click on one goes first.
  const next = cur.moments.find((o) => !o.urls);
  if (wanted() && next) loadMoment(next);
}

function cmpSay(text, bad = false) {
  $("cmpMsg").textContent = text;
  $("cmpMsg").className = `ed-msg mono${bad ? " err" : ""}`;
}

async function showMoment(m) {
  cmpSay("");
  [$("cmpOld").src, $("cmpNew").src] = m.urls;
  await Promise.all([$("cmpOld").decode(), $("cmpNew").decode()]).catch(() => {});
  if (!cmp) return;
  $("cmpPic").hidden = false;
  layoutCompare();
}

/** Places picture and divider. Both pictures fill the same box, so a result with
 *  fewer pixels is enlarged as a player would do it. */
function layoutCompare() {
  if (!cmp) return;
  const stage = $("cmpStage"), sw = stage.clientWidth, sh = stage.clientHeight;
  const nw = $("cmpOld").naturalWidth || 16, nh = $("cmpOld").naturalHeight || 9;
  const real = 1 / (window.devicePixelRatio || 1);
  const k = cmp.full ? real : Math.min(sw / nw, sh / nh);
  const w = nw * k, h = nh * k;
  // The picture may be moved until its edge meets that of the stage.
  const room = (pic, box) => Math.max(0, (pic - box) / 2);
  cmp.x = clamp(cmp.x, -room(w, sw), room(w, sw));
  cmp.y = clamp(cmp.y, -room(h, sh), room(h, sh));
  const left = Math.round((sw - w) / 2 + cmp.x), top = Math.round((sh - h) / 2 + cmp.y);
  Object.assign($("cmpPic").style, { left: `${left}px`, top: `${top}px`, width: `${w}px`, height: `${h}px` });
  // The divider moves over the part of the picture that can be seen.
  const from = Math.max(0, left), to = Math.min(sw, left + w);
  const x = from + (to - from) * cmp.split;
  $("cmpLine").style.left = `${x}px`;
  $("cmpLine").setAttribute("aria-valuenow", Math.round(cmp.split * 100));
  $("cmpNew").style.clipPath = `inset(0 0 0 ${x - left}px)`;
  $("cmpStage").classList.toggle("full", cmp.full);
  $("cmpFit").setAttribute("aria-pressed", !cmp.full);
  $("cmpFull").setAttribute("aria-pressed", cmp.full);
  $("cmpFit").classList.toggle("on", !cmp.full);
  $("cmpFull").classList.toggle("on", cmp.full);
}

function setSplit(v) {
  cmp.split = clamp(v, 0, 1);
  layoutCompare();
}
function setFull(on) {
  cmp.full = on;
  cmp.x = cmp.y = 0;
  layoutCompare();
}

function dragCompare(e) {
  if (!cmp || e.button !== 0) return;
  e.preventDefault();
  $("cmpLine").focus();
  const stage = $("cmpStage");
  const pan = cmp.full && !e.target.closest("#cmpLine");
  const { x, y } = cmp;
  const move = (m) => {
    if (!cmp) return;
    if (pan) {
      cmp.x = x + m.clientX - e.clientX;
      cmp.y = y + m.clientY - e.clientY;
      return layoutCompare();
    }
    const s = stage.getBoundingClientRect(), p = $("cmpPic").getBoundingClientRect();
    const from = Math.max(s.left, p.left), to = Math.min(s.right, p.right);
    setSplit((m.clientX - from) / (to - from));
  };
  const stop = () => {
    stage.removeEventListener("pointermove", move);
    stage.removeEventListener("pointerup", stop);
    stage.removeEventListener("pointercancel", stop);
  };
  stage.setPointerCapture(e.pointerId);
  stage.addEventListener("pointermove", move);
  stage.addEventListener("pointerup", stop);
  stage.addEventListener("pointercancel", stop);
  if (!pan) move(e);
}

function compareKey(e) {
  if (!cmp || e.ctrlKey || e.metaKey || e.altKey) return;
  const step = e.shiftKey ? 0.1 : 0.02;
  if (e.key === "Escape") closeCompare();
  else if (e.key === "ArrowLeft") setSplit(cmp.split - step);
  else if (e.key === "ArrowRight") setSplit(cmp.split + step);
  else if (e.key === "PageUp") goMoment(cmp.at - 1);
  else if (e.key === "PageDown") goMoment(cmp.at + 1);
  else return;
  e.preventDefault();
}

$("cmpClose").onclick = closeCompare;
$("cmpPrev").onclick = () => goMoment(cmp.at - 1);
$("cmpNext").onclick = () => goMoment(cmp.at + 1);
$("cmpFit").onclick = () => setFull(false);
$("cmpFull").onclick = () => setFull(true);
$("cmpStage").addEventListener("pointerdown", dragCompare);
window.addEventListener("resize", layoutCompare);
document.addEventListener("keydown", compareKey);
