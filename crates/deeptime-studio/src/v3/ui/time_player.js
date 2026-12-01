// SPDX-License-Identifier: MPL-2.0
// Geological Time Player: play, pause, step and scrub through every published epoch of a run,
// and follow a live run as each new epoch commits.
//
// The player owns only its own controls. It asks the workbench to show an epoch through
// handlers.seek(epoch, { light }) (light = playback or scrubbing: skip the expensive probe and
// slice refresh) and to warm the next frame through handlers.prefetch(epoch). Playback is
// paced on completion, not on a fixed timer: the next frame is requested only after the
// current one has been drawn and the frame interval has elapsed, so slow loads never queue up.

export const SECONDS_PER_MYR = 3.15576e13;
export const SPEEDS = [0.5, 1, 2, 4];
/** Milliseconds per epoch at 1x. */
export const BASE_FRAME_MS = 1000;

/** Geological age label of a snapshot time, e.g. "12.50 Myr". */
export function ageMyr(simTimeS) {
  if (typeof simTimeS !== "number" || !Number.isFinite(simTimeS)) return "- Myr";
  return `${(simTimeS / SECONDS_PER_MYR).toFixed(2)} Myr`;
}

/** Human label and badge kind of an era slug. */
export function eraLabel(slug) {
  switch (slug) {
    case "deep_time": return { text: "Deep Time", kind: "" };
    case "recent_finisher": return { text: "Recent Finisher", kind: "warn" };
    case "live_dynamics": return { text: "Live Dynamics", kind: "ok" };
    default: return { text: slug ? String(slug).replace(/_/g, " ") : "-", kind: "" };
  }
}

/** Bounded least-recently-used map (Map keeps insertion order; a hit re-inserts the key). */
export class LruCache {
  constructor(capacity) {
    if (!(capacity >= 1)) throw new Error("LruCache capacity must be >= 1");
    this.capacity = capacity;
    this.map = new Map();
  }
  get size() {
    return this.map.size;
  }
  has(key) {
    return this.map.has(key);
  }
  get(key) {
    if (!this.map.has(key)) return undefined;
    const v = this.map.get(key);
    this.map.delete(key);
    this.map.set(key, v);
    return v;
  }
  set(key, value) {
    if (this.map.has(key)) this.map.delete(key);
    this.map.set(key, value);
    while (this.map.size > this.capacity) this.map.delete(this.map.keys().next().value);
    return this;
  }
  delete(key) {
    return this.map.delete(key);
  }
  clear() {
    this.map.clear();
  }
}

/**
 * Memoises an async loader in an LruCache. A rejected load is evicted so a retry refetches.
 * Concurrent callers of the same key share one in-flight promise.
 */
export function cachedLoad(cache, key, load) {
  let p = cache.get(key);
  if (!p) {
    p = load();
    cache.set(key, p);
    p.catch(() => {
      if (cache.map.get(key) === p) cache.delete(key);
    });
  }
  return p;
}

const isTyping = (t) => t instanceof HTMLInputElement || t instanceof HTMLSelectElement ||
  t instanceof HTMLTextAreaElement || (t instanceof HTMLElement && t.isContentEditable);

export class TimePlayer {
  /**
   * els: { root, back, play, fwd, speed, loop, live, lock, slider, epoch, age, era, growth }
   * handlers: { seek(epoch, {light}) -> Promise, prefetch(epoch), onLockChange(on),
   *             onFollowChange(on), onError(err) }
   */
  constructor(els, handlers) {
    this.els = els;
    this.h = handlers;
    this.epochs = [];
    this.index = -1;
    this.playing = false;
    this.speed = 1;
    this.loop = false;
    this.followLive = false;
    this.growing = false;
    this.expected = null;
    this.timer = null;
    this.busy = false;
    this.wire();
    this.render();
  }

  get lockRange() {
    return this.els.lock.checked;
  }
  get current() {
    return this.index >= 0 ? this.epochs[this.index] : null;
  }
  get latest() {
    return this.epochs.length ? this.epochs[this.epochs.length - 1] : null;
  }

  wire() {
    const e = this.els;
    e.play.addEventListener("click", () => this.toggle());
    e.back.addEventListener("click", () => this.userStep(-1));
    e.fwd.addEventListener("click", () => this.userStep(1));
    e.speed.addEventListener("change", () => { this.speed = Number(e.speed.value) || 1; });
    e.loop.addEventListener("change", () => { this.loop = e.loop.checked; });
    e.live.addEventListener("change", () => this.setFollow(e.live.checked));
    e.lock.addEventListener("change", () => this.h.onLockChange && this.h.onLockChange(e.lock.checked));
    // Dragging previews epochs in light mode; releasing loads the full epoch (probe included).
    e.slider.addEventListener("input", () => this.scrub(Number(e.slider.value), true));
    e.slider.addEventListener("change", () => this.scrub(Number(e.slider.value), false));
    window.addEventListener("keydown", (ev) => {
      if (isTyping(ev.target) || ev.ctrlKey || ev.metaKey || ev.altKey) return;
      if (document.querySelector(".modal-backdrop:not([hidden])")) return;
      if (ev.key === " " && !(ev.target instanceof HTMLButtonElement)) {
        ev.preventDefault();
        this.toggle();
      } else if (ev.key === "<" || ev.key === ",") {
        this.userStep(-1);
      } else if (ev.key === ">" || ev.key === ".") {
        this.userStep(1);
      }
    });
  }

  /** New run (or a reloaded one): resets playback onto `epoch`. */
  setRun(epochs, epoch, { growing = false, expected = null } = {}) {
    this.pause();
    this.epochs = [...epochs];
    this.growing = growing;
    this.expected = expected;
    this.index = Math.max(0, this.epochs.indexOf(epoch));
    if (!this.epochs.length) this.index = -1;
    this.render();
  }

  /**
   * Live growth: the run now publishes `epochs`. With Follow Live on, the view advances to the
   * newest epoch as soon as it commits.
   */
  updateEpochs(epochs, { growing = false, expected = null } = {}) {
    const before = this.latest;
    const cur = this.current;
    this.epochs = [...epochs];
    this.growing = growing;
    this.expected = expected;
    this.index = cur === null ? this.epochs.length - 1 : Math.max(0, this.epochs.indexOf(cur));
    this.render();
    const grew = this.latest !== null && this.latest !== before;
    if (grew && this.followLive && !this.playing) this.seekIndex(this.epochs.length - 1, false);
    if (grew && this.playing && !this.timer && !this.busy) this.schedule();
  }

  /** The workbench switched epochs some other way (dropdown, [ ] keys): mirror it. */
  setCurrent(epoch) {
    const i = this.epochs.indexOf(epoch);
    if (i >= 0) this.index = i;
    this.render();
  }

  setSummary(summary) {
    if (!summary || summary.epoch !== this.current) return;
    this.els.age.textContent = ageMyr(summary.sim_time_s);
    const era = eraLabel(summary.era);
    this.els.era.textContent = era.text;
    this.els.era.className = `badge ${era.kind}`;
  }

  /** Turns Follow Live on or off; seek = jump to the newest epoch of the current run now. */
  setFollow(on, { seek = true } = {}) {
    this.followLive = on;
    this.els.live.checked = on;
    if (this.h.onFollowChange) this.h.onFollowChange(on);
    if (on && seek && this.epochs.length && this.index !== this.epochs.length - 1) {
      this.pause();
      this.seekIndex(this.epochs.length - 1, false);
    }
    this.render();
  }

  toggle() {
    if (this.playing) this.stop();
    else this.play();
  }

  /** Pauses and loads the current epoch in full (probe and slice catch up with the frame). */
  stop() {
    this.pause();
    if (this.index >= 0) this.seekIndex(this.index, false);
  }

  async play() {
    if (this.epochs.length < 2 && !this.growing) return;
    // Playing from the last frame restarts from the first (unless we are waiting on growth).
    const restart = this.index >= this.epochs.length - 1 && !(this.followLive && this.growing);
    this.playing = true;
    this.render();
    if (restart) {
      await this.seekIndex(0, true);
      if (!this.playing) return;
    }
    this.schedule();
  }

  pause() {
    this.playing = false;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.render();
  }

  frameMs() {
    return BASE_FRAME_MS / (this.speed || 1);
  }

  schedule() {
    if (!this.playing || this.timer) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.tick();
    }, this.frameMs());
  }

  async tick() {
    if (!this.playing) return;
    let next = this.index + 1;
    if (next >= this.epochs.length) {
      if (this.followLive && this.growing) return; // updateEpochs resumes when growth arrives
      if (!this.loop) {
        this.stop();
        return;
      }
      next = 0;
    }
    const started = performance.now();
    await this.seekIndex(next, true);
    if (!this.playing) return;
    // Pace on completion: never request a frame before the previous one is drawn.
    const spent = performance.now() - started;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.tick();
    }, Math.max(0, this.frameMs() - spent));
  }

  userStep(d) {
    if (!this.epochs.length) return;
    this.pause();
    const i = Math.min(this.epochs.length - 1, Math.max(0, this.index + d));
    if (i === this.index) return;
    if (d < 0 && this.followLive) this.setFollow(false);
    this.seekIndex(i, false);
  }

  scrub(i, light) {
    if (!this.epochs.length) return;
    this.pause();
    // Inspecting history pauses Follow Live so live growth never yanks the view away.
    if (this.followLive && i < this.epochs.length - 1) this.setFollow(false);
    this.seekIndex(i, light);
  }

  async seekIndex(i, light) {
    if (i < 0 || i >= this.epochs.length) return;
    this.index = i;
    this.render();
    const epoch = this.epochs[i];
    this.busy = true;
    try {
      await this.h.seek(epoch, { light });
      const next = this.epochs[i + 1] ?? (this.loop ? this.epochs[0] : undefined);
      if (next !== undefined && this.h.prefetch) this.h.prefetch(next);
    } catch (err) {
      this.pause();
      if (this.h.onError) this.h.onError(err);
    } finally {
      this.busy = false;
    }
  }

  render() {
    const e = this.els;
    const n = this.epochs.length;
    e.root.classList.toggle("empty", n === 0);
    e.slider.min = "0";
    e.slider.max = String(Math.max(0, n - 1));
    e.slider.value = String(Math.max(0, this.index));
    e.slider.disabled = n < 2;
    e.back.disabled = n === 0 || this.index <= 0;
    e.fwd.disabled = n === 0 || this.index >= n - 1;
    e.play.disabled = n < 2 && !this.growing;
    e.play.textContent = this.playing ? "Pause" : "Play";
    e.play.classList.toggle("on", this.playing);
    e.live.checked = this.followLive;
    e.root.classList.toggle("live", this.growing);
    const cur = this.current;
    const last = this.latest;
    if (cur === null) {
      e.epoch.textContent = "Epoch -";
      e.growth.textContent = "";
    } else if (this.growing) {
      const of = this.expected ?? last;
      e.epoch.textContent = `Epoch ${cur} / ${of}`;
      e.growth.textContent = `growing... ${last} committed`;
    } else {
      e.epoch.textContent = `Epoch ${cur} / ${last}`;
      e.growth.textContent = `${n} epochs`;
    }
  }
}
