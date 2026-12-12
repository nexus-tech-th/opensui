import marquee from "./assets/moments/marquee-row/moment.js";

document.documentElement.classList.add("m-enter");

// Keep downloads inline without scripting and on larger displays.
const downloads = document.querySelector("#downloads");
if ("popover" in downloads) {
  const phone = matchMedia("(max-width: 639px)");
  const controls = document.querySelectorAll('[popovertarget="downloads"]');
  function layoutDownloads() {
    if (phone.matches) downloads.popover = "auto";
    else downloads.removeAttribute("popover");
    downloads.setAttribute("role", phone.matches ? "dialog" : "group");
    for (const button of controls) button.hidden = !phone.matches;
  }
  layoutDownloads();
  phone.addEventListener("change", layoutDownloads);
}

const header = document.querySelector(".nav");
const menu = document.querySelector("#navigation");
const toggle = document.querySelector(".nav__toggle");

function showMenu(open) {
  menu.classList.toggle("open", open);
  toggle.setAttribute("aria-expanded", String(open));
  if (open) menu.querySelector("a").focus();
}

toggle.hidden = false;
header.classList.add("ready");
toggle.addEventListener("click", () => showMenu(!menu.classList.contains("open")));
document.addEventListener("click", (event) => {
  if (!toggle.contains(event.target)) showMenu(false);
});
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && menu.classList.contains("open")) {
    showMenu(false);
    toggle.focus();
  }
});
header.addEventListener("focusout", (event) => {
  if (event.relatedTarget && !header.contains(event.relatedTarget)) showMenu(false);
});

// Keep the controls and the text usable even when playback is unavailable.
const video = document.querySelector("#walkthrough");
const chapters = [...document.querySelectorAll("[data-time]")];
const watch = document.querySelector("#watch");

function playFrom(seconds) {
  video.currentTime = seconds;
  video.play().catch(() => video.focus({ preventScroll: true }));
}

if (video.canPlayType("video/mp4")) {
  watch.addEventListener("click", (event) => {
    if (!event.metaKey && !event.ctrlKey && !event.shiftKey) playFrom(0);
  });
  for (const chapter of chapters) {
    chapter.disabled = false;
    chapter.addEventListener("click", () => playFrom(Number(chapter.dataset.time)));
  }
  video.addEventListener("timeupdate", () => {
    const current = chapters.filter((chapter) => Number(chapter.dataset.time) <= video.currentTime).pop();
    for (const chapter of chapters) {
      if (current === chapter) chapter.setAttribute("aria-current", "true");
      else chapter.removeAttribute("aria-current");
    }
  });
}

const platform = document.querySelector(".platforms");
const copy = document.querySelector("#copy");
const result = document.querySelector(".result [role=status]");
let resetStatus;

copy.hidden = false;
platform.addEventListener("change", () => { result.textContent = ""; });
copy.addEventListener("click", async () => {
  const selected = platform.querySelector(":checked");
  const command = document.querySelector(`pre .${selected.value}`);
  clearTimeout(resetStatus);
  try {
    await navigator.clipboard.writeText(command.textContent);
    if (selected.checked) result.textContent = "Command copied";
  } catch {
    if (!selected.checked) return;
    window.getSelection().selectAllChildren(command);
    result.textContent = "Use your device’s Copy action";
  }
  resetStatus = setTimeout(() => { result.textContent = ""; }, 4000);
});

// Mount just the provider row. A static list remains usable with no motion or script.
const providers = document.querySelector(".providers");
const staticList = matchMedia("(prefers-reduced-motion: reduce), (max-width: 1023px)");
let ticker;
function mountProviders() {
  ticker?.destroy?.();
  ticker = marquee(providers, { gap: 104, speed: 32 }, {
    reduced: () => staticList.matches,
    clamp: (value, min, max) => Math.max(min, Math.min(max, value)),
    fontsReady: () => document.fonts.ready,
  });
  providers.dataset.momentMounted = "1";
}
mountProviders();
staticList.addEventListener("change", mountProviders);

const scene = document.querySelector(".scene");
const control = scene.querySelector(".motion");
scene.classList.add("moving");
control.hidden = false;
control.addEventListener("click", () => {
  const paused = scene.classList.toggle("paused");
  control.setAttribute("aria-label", paused ? "Resume animation" : "Pause animation");
});

const gaze = scene.querySelector(".gaze");
const tracksPointer = matchMedia("(hover: hover) and (min-width: 640px) and (prefers-reduced-motion: no-preference)");
scene.addEventListener("pointermove", (event) => {
  if (!tracksPointer.matches || scene.classList.contains("paused")) return;
  const rect = scene.getBoundingClientRect();
  gaze.style.setProperty("--x", `${((event.clientX - rect.left) / rect.width - .5) * 22}px`);
  gaze.style.setProperty("--y", `${((event.clientY - rect.top) / rect.height - .5) * 16}px`);
});
scene.addEventListener("pointerleave", () => {
  gaze.style.removeProperty("--x");
  gaze.style.removeProperty("--y");
});
