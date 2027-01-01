import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import test from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { transformWithEsbuild } from "vite";

const source = fileURLToPath(new URL("../src/", import.meta.url));
async function load(file, stubs = {}) {
  const name = source + file;
  const { code } = await transformWithEsbuild(readFileSync(name, "utf8"), name, { format: "cjs", jsx: "automatic" });
  const mod = { exports: {} };
  const base = createRequire(name);
  new Function("require", "module", "exports", code)(id => id in stubs ? stubs[id] : base(id), mod, mod.exports);
  return mod.exports;
}

const model = await load("widget-model.ts");
const { WidgetStrip } = await load("widget-strip.tsx", { "./widget-model": model });
const settings = {
  cpu: true, gpu: true, ram: true, ping: true, fps: true,
  size: 12, alpha: 255, position: 0, scale: 1, x: null, y: null,
  pinned: false, editing: false, theme: "dark", actions: true,
};
const noMetrics = { ...settings, cpu: false, gpu: false, ram: false, ping: false, fps: false };
const render = (config = settings, readings = model.emptyReadings(), history = [], language = "en") =>
  renderToStaticMarkup(React.createElement(WidgetStrip, { settings: config, readings, history, language }));

test("FPS samples retain only the latest 48 readings without mutating history", () => {
  let history = [];
  for (let sample = 0; sample < 80; sample++) history = model.appendFpsSample(history, sample);
  assert.equal(history.length, 48);
  assert.deepEqual(history, Array.from({ length: 48 }, (_, index) => index + 32));
  const next = model.appendFpsSample(history, 80);
  assert.equal(next.length, 48);
  assert.equal(next[0], 33);
  assert.equal(next.at(-1), 80);
  assert.equal(history[0], 32);
  assert.equal(history.at(-1), 79);
});

test("unavailable and invalid FPS samples occupy a gap while zero remains a valid sample", () => {
  let history = [];
  for (const sample of [60, null, NaN, Infinity, -Infinity, -1, 0]) {
    history = model.appendFpsSample(history, sample);
  }
  assert.deepEqual(history, [60, null, null, null, null, null, 0]);
});

test("FPS history excludes missing samples from extrema and breaks lines at every gap", () => {
  const history = [10, null, 30, 20, NaN, -1, Infinity, 0];
  assert.deepEqual(model.fpsHistory(history), {
    min: 0,
    max: 30,
    segments: ["0.00,9.33", "2.72,2.00 4.09,5.67", "9.53,13.00"],
  });
  assert.equal(history.length, 8);
});

test("empty and flat FPS histories keep honest extrema and finite graph coordinates", () => {
  for (const history of [[], [null, NaN, Infinity, -1]]) {
    assert.deepEqual(model.fpsHistory(history), { min: null, max: null, segments: [] });
  }
  assert.deepEqual(model.fpsHistory([0, 0]), { min: 0, max: 0, segments: ["0.00,13.00 1.36,13.00"] });
  const full = model.fpsHistory(Array(48).fill(144));
  assert.equal(full.min, 144);
  assert.equal(full.max, 144);
  assert.ok(full.segments[0].endsWith("64.00,13.00"));
  assert.doesNotMatch(full.segments[0], /NaN|Infinity/);
});

test("widget layouts account for enabled metrics, font size, and editor controls", () => {
  assert.deepEqual(model.widgetLayout(settings), { width: 444, barHeight: 20, height: 20 });
  assert.deepEqual(model.widgetLayout({ ...noMetrics, fps: true }), { width: 172, barHeight: 20, height: 20 });
  assert.deepEqual(model.widgetLayout({ ...settings, fps: false }), { width: 271, barHeight: 20, height: 20 });
  assert.deepEqual(model.widgetLayout({ ...settings, size: 18 }), { width: 666, barHeight: 26, height: 26 });
  assert.deepEqual(model.widgetLayout(noMetrics), { width: 140, barHeight: 20, height: 20 });
  assert.deepEqual(model.widgetLayout({ ...noMetrics, editing: true, actions: false }), { width: 360, barHeight: 20, height: 74 });
  assert.deepEqual(model.widgetLayout({ ...noMetrics, editing: true }), { width: 360, barHeight: 20, height: 104 });
});

test("server rendering represents unavailable telemetry and extrema with NA", () => {
  const readings = model.emptyReadings();
  assert.deepEqual(readings, { fps: null, cpu: null, gpu: null, ram: null, ping: null });
  const html = render(settings, readings);
  assert.match(html, /aria-label="System readings"/);
  assert.equal((html.match(/NA/g) || []).length, 7);
  assert.equal((html.match(/slipi-strip-metric metric-/g) || []).length, 4);
  assert.doesNotMatch(html, /<svg|<polyline|<span>\d|NA%|NA ms|NaN|Infinity|undefined/);
  const independent = model.emptyReadings();
  readings.fps = 60;
  assert.equal(independent.fps, null);
});

test("the strip rounds live readings, shows FPS extrema, and preserves graph gaps", () => {
  const html = render(settings, { fps: 144.4, cpu: 10.6, gpu: 48.4, ram: 55.5, ping: 23.5 }, [55, null, 144]);
  for (const value of ["144", "11%", "48%", "56%", "24 ms"]) assert.ok(html.includes(`<span>${value}</span>`), value);
  assert.match(html, /<i>↓<\/i>55<i>↑<\/i>144/);
  assert.equal((html.match(/<polyline/g) || []).length, 2);
  assert.match(html, /aria-label="FPS history"/);
  assert.doesNotMatch(html, /NaN|Infinity|undefined/);
});

test("a strip with all metrics disabled shows its localized empty state", () => {
  for (const [language, label] of [["en", "Select readings"], ["ru", "Выберите показатели"]]) {
    const html = render(noMetrics, { fps: 144, cpu: 20, gpu: 30, ram: 40, ping: 50 }, [144], language);
    assert.ok(html.includes(label));
    assert.match(html, /class="slipi-strip-empty"/);
    assert.doesNotMatch(html, /slipi-strip-fps|slipi-strip-metric|<svg|<polyline|<span>\d/);
  }
});
