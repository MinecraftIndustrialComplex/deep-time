// SPDX-License-Identifier: MPL-2.0
// Tiny DOM helpers. Text is always set through textContent, never parsed as HTML, so values
// from run stores (keys, payloads, error messages) cannot inject markup.

/** el("div", { class: "x", onclick: fn, dataset: {...} }, child, "text", ...) */
export function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "class") node.className = v;
    else if (k === "dataset") Object.assign(node.dataset, v);
    else if (k.startsWith("on") && typeof v === "function") node.addEventListener(k.slice(2), v);
    else if (k === "value") node.value = v;
    else node.setAttribute(k, v === true ? "" : String(v));
  }
  append(node, children);
  return node;
}

function append(node, children) {
  for (const c of children) {
    if (c === undefined || c === null || c === false) continue;
    if (Array.isArray(c)) append(node, c);
    else if (c instanceof Node) node.appendChild(c);
    else node.appendChild(document.createTextNode(String(c)));
  }
}

/** Replaces all children of node. */
export function setChildren(node, ...children) {
  node.replaceChildren();
  append(node, children);
}

/** Key/value table: rows = [[label, value, title?], ...]. */
export function kvTable(rows, cls = "kv") {
  return el("table", { class: cls }, el("tbody", {}, rows.map(([k, v, t]) =>
    el("tr", { title: t }, el("th", {}, k), el("td", {}, v)))));
}

/** Data table with a header row. */
export function dataTable(headers, rows, cls = "grid") {
  return el("table", { class: cls },
    el("thead", {}, el("tr", {}, headers.map((h) => el("th", {}, h)))),
    el("tbody", {}, rows.map((r) => el("tr", {}, r.map((c) => el("td", {}, c))))));
}

export const badge = (text, kind = "") => el("span", { class: `badge ${kind}` }, text);

/** Pretty JSON block. */
export const jsonBlock = (v) => el("pre", { class: "json" }, JSON.stringify(v, null, 2));
