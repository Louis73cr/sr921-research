/*
 * radiateur-planning-card — grille semaine × heures pour piloter les radiateurs.
 * L'interface seulement : le planning est enregistré dans le composant Scheduler
 * (nielsfaber/scheduler-component), qui l'exécute. Chaque pièce = des entrées
 * Scheduler taguées `planning:<id>` (+ `planning:<id>:sinon` pour les « sinon »).
 */

export const DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const DAY_LABELS = ["Lun", "Mar", "Mer", "Jeu", "Ven", "Sam", "Dim"];
const INVERT = { is: "not", not: "is", above: "below", below: "above" };

const tagMain = (id) => `planning:${id}`;
const tagElse = (id) => `planning:${id}:sinon`;

export function hhmm(idx, slotMin) {
  const m = idx * slotMin;
  if (m >= 1440) return "00:00";
  return `${String(Math.floor(m / 60)).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;
}

function toMin(t) {
  const m = /^(\d{1,2}):(\d{2})/.exec(t || "");
  return m ? +m[1] * 60 + +m[2] : null;
}

export function expandWeekdays(wd) {
  const out = new Set();
  for (const d of wd || []) {
    if (d === "daily") DAYS.forEach((x) => out.add(x));
    else if (d === "workday") DAYS.slice(0, 5).forEach((x) => out.add(x));
    else if (d === "weekend") ["sat", "sun"].forEach((x) => out.add(x));
    else if (DAYS.includes(d)) out.add(d);
  }
  return DAYS.filter((d) => out.has(d));
}

// Preset de condition (config de la carte) -> format Scheduler.
export function presetToCond(p) {
  const items = p.items || [p];
  return {
    conditions: items.map((c) => {
      for (const k of ["state", "not_state", "above", "below"]) {
        if (c[k] !== undefined) {
          const match_type = { state: "is", not_state: "not", above: "above", below: "below" }[k];
          return { entity_id: c.entity, value: c[k], match_type };
        }
      }
      return { entity_id: c.entity, value: "on", match_type: "is" };
    }),
    condition_type: p.type === "or" ? "or" : "and",
  };
}

// ponytail: above<->below ignore le cas « égal » (valeur pile au seuil = aucune des deux branches).
export function invertCond(cond) {
  return {
    conditions: cond.conditions.map((c) => ({ ...c, match_type: INVERT[c.match_type] })),
    condition_type: cond.condition_type === "or" ? "and" : "or",
  };
}

const cellKey = (c) => (c ? JSON.stringify([c.t, c.cond, c.else ?? null]) : "");

function runsOf(row) {
  const runs = [];
  let i = 0;
  while (i < row.length) {
    let j = i + 1;
    while (j < row.length && cellKey(row[j]) === cellKey(row[i])) j++;
    if (row[i]) runs.push({ start: i, stop: j, cell: row[i] });
    i = j;
  }
  return runs;
}

function slot(start, stop, slotMin, t, entities, hvacMode, cond) {
  const s = {
    start: hhmm(start, slotMin),
    stop: hhmm(stop, slotMin),
    actions: entities.map((e) => ({
      service: "climate.set_temperature",
      entity_id: e,
      service_data: { hvac_mode: hvacMode, temperature: t },
    })),
  };
  if (cond) Object.assign(s, cond, { track_conditions: true });
  return s;
}

// grid[7][n] -> liste de payloads scheduler.add (jours identiques regroupés).
export function compile(grid, room, slotMin, hvacMode = "heat") {
  const groups = { main: new Map(), else: new Map() };
  grid.forEach((row, d) => {
    const runs = runsOf(row);
    const main = runs.map((r) => slot(r.start, r.stop, slotMin, r.cell.t, room.entities, hvacMode, r.cell.cond));
    // « sinon » : on refait les créneaux sur la température sinon (des cases voisines identiques fusionnent).
    const elseRow = row.map((c) => (c?.cond && c.else != null ? { t: c.else, cond: c.cond, else: null } : null));
    const els = runsOf(elseRow).map((r) => slot(r.start, r.stop, slotMin, r.cell.t, room.entities, hvacMode, invertCond(r.cell.cond)));
    for (const [kind, slots] of [["main", main], ["else", els]]) {
      if (!slots.length) continue;
      const k = JSON.stringify(slots);
      if (!groups[kind].has(k)) groups[kind].set(k, { slots, days: [] });
      groups[kind].get(k).days.push(DAYS[d]);
    }
  });
  const out = [];
  for (const kind of ["main", "else"]) {
    for (const { slots, days } of groups[kind].values()) {
      const label = days.length === 7 ? "tous les jours" : days.map((d) => DAY_LABELS[DAYS.indexOf(d)]).join(" ");
      out.push({
        weekdays: days.length === 7 ? ["daily"] : days,
        timeslots: slots,
        repeat_type: "repeat",
        name: `Planning ${room.name} ${label}${kind === "else" ? " (sinon)" : ""}`,
        tags: [kind === "main" ? tagMain(room.id) : tagElse(room.id)],
      });
    }
  }
  return out;
}

const tempOf = (ts, entities) => {
  const a = (ts.actions || []).find((x) => !entities || entities.includes(x.entity_id)) || {};
  const t = a.service_data?.temperature;
  return typeof t === "number" ? t : t != null && !isNaN(+t) ? +t : null;
};

// Remplit la grille depuis des entrées Scheduler. kind: "main" | "else".
export function fillGrid(grid, schedule, slotMin, kind = "main", entities = null) {
  const n = grid[0].length;
  for (const day of expandWeekdays(schedule.weekdays)) {
    const d = DAYS.indexOf(day);
    for (const ts of schedule.timeslots || []) {
      const a = toMin(ts.start);
      let b = toMin(ts.stop);
      const t = tempOf(ts, entities);
      if (a == null || t == null) continue;
      if (b == null) b = a + slotMin; // créneau ponctuel
      const i0 = Math.round(a / slotMin);
      const i1 = b === 0 || b <= a ? n : Math.round(b / slotMin);
      for (let i = i0; i < Math.min(i1, n); i++) {
        if (kind === "else") {
          if (grid[d][i]) grid[d][i] = { ...grid[d][i], else: t };
        } else {
          const cond = ts.conditions?.length ? { conditions: ts.conditions, condition_type: ts.condition_type || "and" } : null;
          grid[d][i] = { t, cond, else: null };
        }
      }
    }
  }
  return grid;
}

export const emptyGrid = (n) => DAYS.map(() => Array(n).fill(null));

export function parse(schedules, roomId, n, slotMin) {
  const grid = emptyGrid(n);
  const has = (s, tag) => (s.tags || []).includes(tag);
  schedules.filter((s) => has(s, tagMain(roomId))).forEach((s) => fillGrid(grid, s, slotMin, "main"));
  schedules.filter((s) => has(s, tagElse(roomId))).forEach((s) => fillGrid(grid, s, slotMin, "else"));
  return grid;
}

function tempColor(t) {
  if (t == null) return "rgba(255,255,255,.04)";
  // Rampe froid -> chaud (teintes adoucies pour le theme vitre) : 7 bleu, 15 bleu-vert, 17 vert d'eau, 19 ambre, 21 corail.
  const S = [[7, 218, 55, 50], [15, 192, 50, 42], [17, 168, 42, 40], [19, 38, 72, 50], [20, 24, 74, 52], [22, 6, 68, 52]];
  const v = Math.max(S[0][0], Math.min(S[S.length - 1][0], t));
  let i = 0; while (i < S.length - 2 && v > S[i + 1][0]) i++;
  const [a, b] = [S[i], S[i + 1]], k = (v - a[0]) / (b[0] - a[0]), m = (j) => a[j] + (b[j] - a[j]) * k;
  return `hsl(${m(1).toFixed(0)} ${m(2).toFixed(0)}% ${m(3).toFixed(0)}% / .88)`;
}

const condSame = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

if (typeof customElements !== "undefined" && !customElements.get("radiateur-planning-card")) {
  class RadiateurPlanningCard extends HTMLElement {
    setConfig(config) {
      if (!Array.isArray(config.rooms) || !config.rooms.length) throw new Error("rooms: liste de pièces requise");
      for (const r of config.rooms) {
        if (!r.id || !Array.isArray(r.entities) || !r.entities.length) throw new Error("chaque pièce : id + entities");
        if (!/^[a-z0-9_-]+$/.test(r.id)) throw new Error(`id invalide : ${r.id} (a-z 0-9 _ -)`);
      }
      // HA passe une config gelée : on copie au lieu de modifier.
      this._cfg = {
        slot_minutes: 60,
        temperatures: [7, 15, 17, 19, 20, 21],
        conditions: [],
        hvac_mode: "heat",
        ...config,
        rooms: config.rooms.map((r) => ({ ...r, name: r.name || r.id })),
      };
      if (1440 % this._cfg.slot_minutes) throw new Error("slot_minutes doit diviser 1440 (15, 30, 60…)");
      this._n = 1440 / this._cfg.slot_minutes;
      this._room = this._room && config.rooms.some((r) => r.id === this._room) ? this._room : config.rooms[0].id;
      this._brush = { t: this._cfg.temperatures[Math.floor(this._cfg.temperatures.length / 2)] };
      this._dc = this._dc || {}; // id pièce -> condition de chaque jour [{cond, else}] x7
      this._drafts = this._drafts || {}; // id pièce -> grille non enregistrée
      this._built = false;
      if (this._hass) this._build();
    }

    set hass(hass) {
      const first = !this._hass;
      this._hass = hass;
      if (!this._cfg) return;
      if (!this._built) this._build();
      if (first) this._load();
      else this._renderLive();
    }

    getCardSize() {
      return 10;
    }

    static getStubConfig() {
      return { rooms: [{ id: "salon", name: "Salon", entities: [] }] };
    }

    get room() {
      return this._cfg.rooms.find((r) => r.id === this._room);
    }

    async _load() {
      try {
        this._all = await this._hass.callWS({ type: "scheduler" });
      } catch (e) {
        this._msg(`Scheduler injoignable : ${e.message || e}`, true);
        this._all = [];
      }
      this._showRoom();
    }

    // Affiche la pièce courante : son brouillon s'il y en a un, sinon ce qui est enregistré.
    _showRoom() {
      this._grid = this._drafts[this._room] || parse(this._all || [], this._room, this._n, this._cfg.slot_minutes);
      // Condition d'un jour = celle de sa première case remplie.
      this._dc[this._room] ??= this._grid.map((row) => {
        const c = row.find((x) => x?.cond);
        return c ? { cond: c.cond, else: c.else } : { cond: null, else: null };
      });
      this._renderGrid();
      this._renderLive();
    }

    get _dirty() {
      return !!this._drafts[this._room];
    }

    _markDirty() {
      this._drafts[this._room] = this._grid;
      this._renderButtons();
    }

    _ours(kind, roomId = this._room) {
      const tags = kind === "else" ? [tagElse(roomId)] : kind === "main" ? [tagMain(roomId)] : [tagMain(roomId), tagElse(roomId)];
      return (this._all || []).filter((s) => (s.tags || []).some((t) => tags.includes(t)));
    }

    _targets(s, ents = this.room.entities) {
      return (s.timeslots || []).some((ts) => (ts.actions || []).some((a) => ents.includes(a.entity_id || a.service_data?.entity_id)));
    }

    // Demandes temporaires (bot WhatsApp) : schedule « Bot : remettre … » qui remet les réglages à la fin.
    _temps() {
      return (this._all || []).filter((s) => ((s.tags || []).includes("temporaire") || /^Bot : remettre/.test(s.name || "")) && this._targets(s));
    }

    // Un boost bot est-il actif sur cette pièce ? (sert à ne pas écraser le boost en enregistrant.)
    _held(roomId) {
      const ents = this._cfg.rooms.find((r) => r.id === roomId)?.entities || [];
      return (this._all || []).some((s) => ((s.tags || []).includes("temporaire") || /^Bot : remettre/.test(s.name || "")) && this._targets(s, ents));
    }

    _conflicts() {
      const skip = new Set([...this._ours(), ...this._temps()].map((s) => s.entity_id));
      return (this._all || []).filter((s) => !skip.has(s.entity_id) && this._targets(s));
    }

    // Fin d'une demande temporaire (Date) ou null.
    _tempEnd(s) {
      const ts = s.timestamps?.[0] || (s.start_date && s.timeslots?.[0]?.start ? `${s.start_date}T${s.timeslots[0].start}` : null);
      const d = ts ? new Date(ts) : null;
      return d && !isNaN(d) ? d : null;
    }

    _condLabel(cond) {
      if (!cond) return "";
      const p = this._cfg.conditions.find((p) => condSame(presetToCond(p), cond));
      if (p) return p.name;
      return cond.conditions.map((c) => `${c.entity_id} ${c.match_type} ${c.value}`).join(cond.condition_type === "or" ? " ou " : " et ");
    }

    _build() {
      this._built = true;
      if (!this.shadowRoot) this.attachShadow({ mode: "open" });
      const c = this._cfg;
      const tabs = c.rooms.length > 1
        ? `<div class="tabs">${c.rooms.map((r) => `<button data-room="${esc(r.id)}">${esc(r.name)}</button>`).join("")}</div>`
        : "";
      const step = c.slot_minutes;
      const heads = Array.from({ length: this._n }, (_, i) => {
        const m = i * step;
        return `<th data-col="${i}" title="${hhmm(i, step)}">${m % 120 === 0 ? `${m / 60}h` : ""}</th>`;
      }).join("");
      const rows = DAY_LABELS.map(
        (l, d) => `<tr><th class="day" data-row="${d}">${l}</th>${Array.from({ length: this._n }, (_, i) => `<td data-d="${d}" data-i="${i}"></td>`).join("")}</tr>`
      ).join("");
      this.shadowRoot.innerHTML = `
<style>
  :host { display:block; }
  ha-card { padding:16px 18px; }
  .top { display:flex; align-items:center; gap:8px; flex-wrap:wrap; }
  .title { font-size:1.25em; font-weight:500; flex:1; letter-spacing:.2px; }
  .tabs { display:flex; gap:6px; flex-wrap:wrap; margin:12px 0 10px; }
  button { font:inherit; font-size:.9em; border:none; background:rgba(255,255,255,.07); color:var(--primary-text-color, #222); border-radius:999px; padding:6px 14px; cursor:pointer; transition:background .15s, transform .1s; }
  button:hover:not(:disabled) { background:rgba(255,255,255,.14); }
  button:active:not(:disabled) { transform:scale(.97); }
  button.on { background:var(--primary-color, #03a9f4); color:var(--text-primary-color, #fff); box-shadow:0 2px 10px rgba(0,0,0,.25); }
  button:disabled { opacity:.35; cursor:default; }
  .palette { display:flex; gap:6px; flex-wrap:wrap; align-items:center; margin:10px 0; }
  .palette input, .derog input, .derog select { font:inherit; font-size:.9em; padding:6px 10px; border-radius:999px; border:none; background:rgba(255,255,255,.07); color:var(--primary-text-color); }
  .palette input { width:70px; }
  .palette select { font:inherit; padding:3px; max-width:220px; }
  .chip { min-width:48px; color:#fff; font-weight:500; text-shadow:0 1px 2px #0006; }
  .chip.on { outline:2px solid #fff; outline-offset:1px; box-shadow:none; }
  .wrap { overflow-x:auto; touch-action:pan-x; }
  table { border-collapse:separate; border-spacing:2px; touch-action:none; user-select:none; width:100%; }
  th { font-weight:400; font-size:.72em; color:var(--secondary-text-color); padding:0 0 3px; cursor:pointer; text-align:left; }
  th.day { padding-right:8px; font-size:.85em; text-align:right; width:34px; color:var(--primary-text-color); opacity:.8; }
  td { min-width:24px; height:28px; border:none; border-radius:5px; text-align:center; font-size:.72em; font-weight:500; line-height:1; color:#fff; text-shadow:0 1px 2px #0007; cursor:crosshair; position:relative; padding:0; transition:filter .1s; }
  td:hover { filter:brightness(1.2); }
  td.cont { color:transparent; text-shadow:none; }
  td small { display:block; font-size:.85em; opacity:.85; }
  td.cond::after { content:""; position:absolute; top:3px; right:3px; width:5px; height:5px; border-radius:50%; background:#fff; box-shadow:0 0 0 1px #0006; }
  td.now { box-shadow:0 0 0 2px #fff, 0 0 12px rgba(255,255,255,.6); z-index:1; }
  .live { display:flex; flex-wrap:wrap; gap:6px; margin:2px 0 6px; }
  .live span { font-size:.8em; padding:4px 10px; border-radius:999px; background:rgba(255,255,255,.06); color:var(--secondary-text-color); }
  .live b { color:var(--primary-text-color); font-weight:500; }
  .derog { display:flex; flex-wrap:wrap; gap:8px; align-items:center; margin:12px 0 4px; padding:10px 12px; border-radius:14px; background:rgba(255,255,255,.04); border:1px dashed rgba(255,255,255,.15); font-size:.9em; }
  .derog .lbl { font-weight:500; margin-right:4px; }
  .derog button.go { background:#ff7043; color:#fff; font-weight:500; }
  details.dd { font-size:.85em; margin-top:10px; }
  details.dd summary { cursor:pointer; color:var(--secondary-text-color); }
  .days { font-size:.85em; margin-top:8px; display:grid; gap:4px; }
  .days div { display:flex; gap:6px; align-items:center; }
  .days span { width:32px; }
  .days select { font:inherit; padding:4px 8px; max-width:220px; border-radius:8px; border:none; background:rgba(255,255,255,.07); color:var(--primary-text-color); }
  .unsaved { font-size:.85em; color:var(--warning-color, #e65100); margin:4px 0; }
  .msg { font-size:.85em; margin:6px 0; min-height:1.2em; }
  .msg.err { color:var(--error-color, #c00); }
  td.tmp { background-image:repeating-linear-gradient(45deg, #0000 0 5px, rgba(255,255,255,.28) 5px 8px) !important; }
  .temp { font-size:.88em; margin:8px 0; padding:8px 12px; border-radius:14px; background:linear-gradient(90deg, rgba(255,152,0,.85), rgba(255,87,34,.75)); color:#fff; display:flex; gap:8px; align-items:center; flex-wrap:wrap; }
  .temp span { flex:1; }
  .conf { font-size:.85em; margin-top:10px; border-top:1px solid var(--divider-color, #8884); padding-top:6px; }
  .conf div { display:flex; gap:6px; align-items:center; margin:3px 0; flex-wrap:wrap; }
  .conf span { flex:1; }
</style>
<ha-card>
  <div class="top">
    <div class="title">${esc(c.title || "Planning chauffage")}</div>
    <button id="toggle"></button>
    <button id="cancel" disabled>Annuler</button>
    <button id="save" class="on" disabled>Enregistrer</button>
  </div>
  ${tabs}
  <div class="unsaved" id="unsaved" hidden>Modifications non enregistrées (pièces marquées •) — pense à Enregistrer.</div>
  <div class="live" id="live"></div>
  <div id="temp"></div>
  <div class="palette" id="palette">
    ${c.temperatures.map((t) => `<button class="chip" data-t="${t}" style="background:${tempColor(t)}">${t}°</button>`).join("")}
    <input id="custom" type="number" step="0.5" min="5" max="30" placeholder="°C">
    <button data-t="">Effacer</button>
  </div>
  <div class="wrap"><table id="grid"><thead><tr><th></th>${heads}</tr></thead><tbody>${rows}</tbody></table></div>
  <div class="derog" id="derog">
    <span class="lbl">⏳ Dérogation temporaire</span>
    <select id="dt">${c.temperatures.map((t) => `<option value="${t}"${t === 19 ? " selected" : ""}>${t} °C</option>`).join("")}<option value="off">Éteint</option></select>
    <select id="dd"><option value="1h">pendant 1 h</option><option value="2h" selected>pendant 2 h</option><option value="3h">pendant 3 h</option><option value="4h">pendant 4 h</option><option value="minuit">jusqu'à minuit</option><option value="demain7">jusqu'à demain 7 h</option><option value="24h">pendant 24 h</option><option value="3j">pendant 3 jours</option><option value="7j">pendant 7 jours</option><option value="date">jusqu'au…</option></select>
    <input id="dx" type="datetime-local" hidden>
    <button class="go" id="dgo">Appliquer</button>
  </div>
  <details class="dd"><summary>Conditions par jour</summary><div class="days" id="days"></div></details>
  <div class="msg" id="msg"></div>
  <div class="conf" id="conf"></div>
</ha-card>`;
      const $ = (s) => this.shadowRoot.querySelector(s);
      this._$ = $;

      $(".tabs")?.addEventListener("click", (e) => {
        const id = e.target.dataset?.room;
        if (!id || id === this._room) return;
        this._room = id;
        this._showRoom();
      });
      $("#palette").addEventListener("click", (e) => {
        if (e.target.dataset?.t === undefined) return;
        const v = e.target.dataset.t;
        this._brush.t = v === "" ? null : +v;
        $("#custom").value = "";
        this._renderPalette();
      });
      $("#custom").addEventListener("change", (e) => {
        const v = parseFloat(e.target.value);
        if (!isNaN(v)) this._brush.t = v;
        this._renderPalette();
      });
      // Condition par jour : s'applique tout de suite à toutes les cases remplies du jour.
      $("#days").addEventListener("change", (e) => {
        const d = +e.target.dataset.d;
        const dc = this._dc[this._room][d];
        const v = e.target.value;
        if (e.target.classList.contains("dcond")) {
          if (v === "") Object.assign(dc, { cond: null, else: null });
          else if (v !== "raw") dc.cond = presetToCond(c.conditions[+v]);
        } else dc.else = v === "" ? null : +v;
        let changed = false;
        this._grid[d].forEach((cell, i) => {
          if (!cell) return;
          const nc = { t: cell.t, cond: dc.cond, else: dc.cond ? dc.else : null };
          if (cellKey(nc) === cellKey(cell)) return;
          this._grid[d][i] = nc;
          this._renderCell(d, i);
          changed = true;
        });
        if (changed && !this._dirty) this._markDirty();
        this._renderDays();
      });

      // Peinture : clic / glisser sur les cases, clic sur un jour ou une heure = toute la ligne / colonne.
      const table = $("#grid");
      const paintAt = (x, y) => {
        const td = this.shadowRoot.elementFromPoint(x, y);
        if (td?.tagName === "TD") this._paint(+td.dataset.d, +td.dataset.i);
      };
      table.addEventListener("pointerdown", (e) => {
        const el = e.target;
        if (el.dataset.row !== undefined) {
          for (let i = 0; i < this._n; i++) this._paint(+el.dataset.row, i);
        } else if (el.dataset.col !== undefined) {
          for (let d = 0; d < 7; d++) this._paint(d, +el.dataset.col);
        } else if (el.tagName === "TD") {
          this._painting = true;
          this._paint(+el.dataset.d, +el.dataset.i);
        }
      });
      table.addEventListener("pointermove", (e) => this._painting && paintAt(e.clientX, e.clientY));
      const stop = () => (this._painting = false);
      window.addEventListener("pointerup", stop);
      window.addEventListener("pointercancel", stop);

      $("#cancel").addEventListener("click", () => {
        delete this._drafts[this._room];
        delete this._dc[this._room];
        this._showRoom();
      });
      $("#save").addEventListener("click", () => this._save());
      $("#temp").addEventListener("click", async (e) => {
        const ent = e.target.closest("button")?.dataset.ent;
        if (!ent) return;
        // Remet tout de suite les réglages d'avant et réactive les plannings, puis supprime la demande.
        await this._hass.callService("scheduler", "run_action", { entity_id: ent, skip_conditions: true });
        await this._hass.callService("scheduler", "remove", { entity_id: ent });
        this._msg("Demande temporaire annulée, planning normal remis.");
        setTimeout(() => this._load(), 1000);
      });
      $("#toggle").addEventListener("click", () => this._toggle());
      $("#dd").addEventListener("change", (e) => ($("#dx").hidden = e.target.value !== "date"));
      $("#dgo").addEventListener("click", () => this._derog());
      $("#conf").addEventListener("click", (e) => {
        const b = e.target.closest("button");
        if (!b) return;
        const s = (this._all || []).find((x) => x.entity_id === b.dataset.ent);
        if (!s) return;
        if (b.dataset.act === "import") {
          fillGrid(this._grid, s, c.slot_minutes, "main", this.room.entities);
          this._markDirty();
          this._renderGrid();
          this._msg(`« ${s.name} » importé dans la grille (conditions incluses) — vérifie puis Enregistrer.`);
        } else {
          const on = this._hass.states[s.entity_id]?.state !== "off";
          this._hass.callService("switch", on ? "turn_off" : "turn_on", { entity_id: s.entity_id });
        }
      });
      this._renderPalette();
      if (this._grid) this._renderGrid(); // setConfig rappelé par HA après le premier chargement
    }

    _paint(d, i) {
      const t = this._brush.t;
      const dc = this._dc[this._room][d];
      const cell = t == null ? null : { t, cond: dc.cond, else: dc.cond ? dc.else : null };
      if (cellKey(cell) === cellKey(this._grid[d][i])) return;
      this._grid[d][i] = cell;
      this._renderCell(d, i);
      if (!this._dirty) this._markDirty();
    }

    // Derogation temporaire depuis la carte : script.chauffage_derogation (meme mecanique que le bot / les absences).
    async _derog() {
      const $ = this._$, now = new Date(), v = $("#dd").value, t = $("#dt").value;
      let end = new Date(now);
      const h = { "1h": 1, "2h": 2, "3h": 3, "4h": 4, "24h": 24, "3j": 72, "7j": 168 }[v];
      if (h) end = new Date(now.getTime() + h * 3600e3);
      else if (v === "minuit") { end.setDate(end.getDate() + 1); end.setHours(0, 0, 0, 0); }
      else if (v === "demain7") { end.setDate(end.getDate() + 1); end.setHours(7, 0, 0, 0); }
      else end = new Date($("#dx").value);
      if (isNaN(end) || end - now < 60e3) return this._msg("Choisis une fin dans le futur.", true);
      if (end - now > 7 * 864e5) return this._msg("7 jours maximum.", true);
      const p = (n) => String(n).padStart(2, "0");
      const fin = `${end.getFullYear()}-${p(end.getMonth() + 1)}-${p(end.getDate())} ${p(end.getHours())}:${p(end.getMinutes())}:00`;
      const off = t === "off";
      try {
        for (const s of this._temps()) { // une seule derogation par piece : l'ancienne est d'abord annulee
          await this._hass.callService("scheduler", "run_action", { entity_id: s.entity_id, skip_conditions: true });
          await this._hass.callService("scheduler", "remove", { entity_id: s.entity_id });
        }
        await this._hass.callService("script", "chauffage_derogation", {
          radiateurs: this.room.entities, temperature: off ? 5 : +t, jusqu_a: fin,
          libelle: `${this.room.name} : ${off ? "éteint" : t + " °C"} (manuel)`, tag: "derogation" });
        if (off) await this._hass.callService("climate", "turn_off", { entity_id: this.room.entities });
        this._msg(`Dérogation appliquée à ${this.room.name} jusqu'au ${end.toLocaleString("fr-FR", { weekday: "short", day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" })}.`);
      } catch (e) { this._msg(`Échec : ${e.message || e}`, true); }
      setTimeout(() => this._load(), 1500);
    }

    // Texte seulement au debut d'une plage de meme valeur.
    _labelRow(d) {
      const cells = this.shadowRoot.querySelectorAll(`td[data-d="${d}"]`);
      let prev = null;
      cells.forEach((td) => { const k = td.innerHTML + "|" + td.className.replace(/\b(cont|now)\b/g, ""); td.classList.toggle("cont", k === prev); prev = k; });
    }

    _renderPalette() {
      this.shadowRoot.querySelectorAll("#palette [data-t]").forEach((b) => {
        const v = b.dataset.t;
        b.classList.toggle("on", v === "" ? this._brush.t == null : +v === this._brush.t);
      });
    }

    _renderCell(d, i) {
      const td = this._$(`td[data-d="${d}"][data-i="${i}"]`);
      const c = this._grid[d][i];
      td.style.background = tempColor(c?.t);
      td.innerHTML = c ? `${c.t}${c.cond ? `<small>${c.else != null ? c.else : "–"}</small>` : ""}` : "";
      td.classList.toggle("cond", !!c?.cond);
      const tmp = this._tmp && this._inTemp(d, i);
      td.classList.toggle("tmp", !!tmp);
      if (tmp) {
        td.style.background = tempColor(this._tmp.t);
        td.innerHTML = this._tmp.t ?? "";
      }
      const when = `${DAY_LABELS[d]} ${hhmm(i, this._cfg.slot_minutes)}–${hhmm(i + 1, this._cfg.slot_minutes)}`;
      td.title = !c
        ? `${when} : rien (garde la consigne précédente)`
        : `${when} : ${c.t}°${c.cond ? ` si ${this._condLabel(c.cond)}, sinon ${c.else != null ? c.else + "°" : "rien"}` : ""}`;
      this._labelRow(d);
    }

    // La case (jour d, créneau i) tombe-t-elle, dans sa prochaine occurrence, avant la fin de la demande ?
    _inTemp(d, i) {
      const now = new Date();
      const start = new Date(now.getFullYear(), now.getMonth(), now.getDate() - ((now.getDay() + 6) % 7) + d, 0, i * this._cfg.slot_minutes);
      if (start.getTime() + this._cfg.slot_minutes * 60000 <= now) start.setDate(start.getDate() + 7);
      return start < this._tmp.end;
    }

    _tempSig() {
      const e = this._hass?.states[this.room.entities[0]];
      return `${this._room}|${this._temps()[0]?.entity_id}|${e?.state}|${e?.attributes.temperature}|${this._nowKey}`;
    }

    _renderTemp() {
      const s = this._temps()[0];
      const end = s && this._tempEnd(s);
      const e0 = this._hass?.states[this.room.entities[0]];
      this._tmp = end ? { end, t: e0?.state === "off" ? "off" : e0?.attributes.temperature } : null;
      this._tmpSig = this._tempSig();
      const fmt = end?.toLocaleString("fr-FR", { weekday: "short", day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
      this._$("#temp").innerHTML = end
        ? `<div class="temp"><span>${(s.tags || []).includes("absence") ? "🏠" : "⏳"} ${/^Bot : /.test(s.name || "") ? "Demande temporaire (WhatsApp)" : esc(s.name)} : ${this._tmp.t === "off" ? "éteint" : `${esc(this._tmp.t)}°`} jusqu'au ${esc(fmt)} — le planning est suspendu (cases hachurées).</span><button data-ent="${esc(s.entity_id)}">Annuler</button></div>`
        : "";
    }

    _renderDays() {
      const c = this._cfg;
      const opt = (v, label, sel) => `<option value="${v}"${sel ? " selected" : ""}>${esc(label)}</option>`;
      this._$("#days").innerHTML =
        `<b>Conditions par jour</b>` +
        this._dc[this._room]
          .map((dc, d) => {
            const pi = dc.cond ? c.conditions.findIndex((p) => condSame(presetToCond(p), dc.cond)) : -1;
            const conds =
              opt("", "Toujours", !dc.cond) +
              c.conditions.map((p, i) => opt(i, `Si ${p.name}`, i === pi)).join("") +
              (dc.cond && pi < 0 ? opt("raw", `Si ${this._condLabel(dc.cond)}`, true) : "");
            const temps = [...new Set([...c.temperatures, ...(dc.else != null ? [dc.else] : [])])].sort((a, b) => a - b);
            const els = opt("", "sinon : ne rien changer", dc.else == null) + temps.map((t) => opt(t, `sinon ${t}°`, t === dc.else)).join("");
            return `<div><span>${DAY_LABELS[d]}</span><select class="dcond" data-d="${d}">${conds}</select>${
              dc.cond ? `<select class="delse" data-d="${d}">${els}</select>` : ""
            }</div>`;
          })
          .join("");
    }

    _renderGrid() {
      this._renderDays();
      this._renderTemp();
      this.shadowRoot.querySelectorAll(".tabs button").forEach((b) => b.classList.toggle("on", b.dataset.room === this._room));
      for (let d = 0; d < 7; d++) for (let i = 0; i < this._n; i++) this._renderCell(d, i);
      this._renderButtons();
      this._renderConflicts();
    }

    _renderButtons() {
      const n = Object.keys(this._drafts).length;
      const save = this._$("#save");
      save.disabled = !n;
      save.textContent = n > 1 ? `Enregistrer (${n} pièces)` : "Enregistrer";
      this._$("#cancel").disabled = !this._dirty;
      this.shadowRoot.querySelectorAll(".tabs button").forEach((b) => {
        const r = this._cfg.rooms.find((x) => x.id === b.dataset.room);
        b.textContent = r.name + (this._drafts[r.id] ? " •" : "");
        b.title = this._drafts[r.id] ? "Modifications non enregistrées" : "";
      });
      this._$("#unsaved").hidden = !n;
    }

    _renderConflicts() {
      const list = this._conflicts();
      this._$("#conf").innerHTML = list.length
        ? `<b>Autres plannings sur ces radiateurs</b> (ils se battent avec celui-ci s'ils restent actifs) :` +
          list
            .map((s) => {
              const on = this._hass.states[s.entity_id]?.state !== "off";
              return `<div><span>${esc(s.name || s.entity_id)} — ${on ? "actif" : "désactivé"}</span>
                <button data-act="import" data-ent="${esc(s.entity_id)}">Importer</button>
                <button data-act="toggle" data-ent="${esc(s.entity_id)}">${on ? "Désactiver" : "Activer"}</button></div>`;
            })
            .join("")
        : "";
    }

    _renderLive() {
      if (!this._grid || !this._hass) return;
      const st = this._hass.states;
      this._$("#live").innerHTML = this.room.entities
        .map((e) => {
          const s = st[e];
          if (!s) return `<span>${esc(e)} : introuvable</span>`;
          const name = (s.attributes.friendly_name || e).replace(/^Radiateur\s*/i, "");
          const heat = s.attributes.hvac_action === "heating" ? " 🔥" : "";
          return `<span>${esc(name)} · <b>${s.attributes.current_temperature ?? "?"}°</b> → ${s.state === "off" ? "éteint" : `${s.attributes.temperature ?? "?"}°`}${heat}</span>`;
        })
        .join("");
      const ours = this._ours();
      const on = ours.length && ours.every((s) => st[s.entity_id]?.state !== "off");
      const t = this._$("#toggle");
      t.textContent = !ours.length ? "Non enregistré" : on ? "Actif" : "En pause";
      t.disabled = !ours.length;
      t.classList.toggle("on", !!on);
      // case courante
      const now = new Date();
      const d = (now.getDay() + 6) % 7;
      const i = Math.floor((now.getHours() * 60 + now.getMinutes()) / this._cfg.slot_minutes);
      if (this._nowKey !== `${d}-${i}`) {
        this.shadowRoot.querySelector("td.now")?.classList.remove("now");
        this._$(`td[data-d="${d}"][data-i="${i}"]`)?.classList.add("now");
        this._nowKey = `${d}-${i}`;
      }
      // Un planning créé ailleurs (bot) : on recharge la liste.
      const n = Object.keys(st).filter((e) => e.startsWith("switch.schedule_")).length;
      if (this._seenN === undefined) this._seenN = n;
      if (n !== this._seenN) {
        this._seenN = n;
        this._load();
        return;
      }
      if (this._tmpSig !== this._tempSig()) this._renderGrid();
      if (this._confSig !== JSON.stringify(this._conflicts().map((s) => st[s.entity_id]?.state))) {
        this._confSig = JSON.stringify(this._conflicts().map((s) => st[s.entity_id]?.state));
        this._renderConflicts();
      }
    }

    async _toggle() {
      const ours = this._ours();
      const on = ours.every((s) => this._hass.states[s.entity_id]?.state !== "off");
      await this._hass.callService("switch", on ? "turn_off" : "turn_on", { entity_id: ours.map((s) => s.entity_id) });
    }

    // Enregistre toutes les pièces modifiées.
    async _save() {
      this._$("#save").disabled = true;
      const done = [];
      for (const [id, grid] of Object.entries(this._drafts)) {
        const room = this._cfg.rooms.find((r) => r.id === id);
        const payloads = compile(grid, room, this._cfg.slot_minutes, this._cfg.hvac_mode);
        const old = this._ours(undefined, id);
        const held = this._held(id); // boost bot actif sur cette pièce
        try {
          if (held) {
            // Pièce sous boost : on retire D'ABORD pour que les schedulers recréés gardent
            // le même entity_id (le scheduler de remise du bot les réactivera à la fin).
            for (const s of old) await this._hass.callService("scheduler", "remove", { entity_id: s.entity_id });
            for (const p of payloads) await this._hass.callService("scheduler", "add", p);
          } else {
            // Ajout d'abord : si ça échoue (validation), l'ancien planning reste en place.
            for (const p of payloads) await this._hass.callService("scheduler", "add", p);
            for (const s of old) await this._hass.callService("scheduler", "remove", { entity_id: s.entity_id });
          }
        } catch (e) {
          this._msg(`Échec pour ${room.name} : ${e.message || e}${done.length ? ` (déjà enregistré : ${done.join(", ")})` : ""}`, true);
          this._renderButtons();
          return;
        }
        if (held) {
          // Garder le boost gagnant : le planning fraîchement enregistré reste SUSPENDU
          // jusqu'à la fin du boost (le bot le réactive via son scheduler de remise).
          try {
            this._all = await this._hass.callWS({ type: "scheduler" });
            const neuf = this._ours(undefined, id).map((s) => s.entity_id);
            if (neuf.length) await this._hass.callService("switch", "turn_off", { entity_id: neuf });
          } catch (e) {
            /* non bloquant : au pire le planning reprend la main tout de suite */
          }
        }
        delete this._drafts[id];
        delete this._dc[id]; // recalculé depuis ce qui est enregistré
        done.push(room.name);
      }
      this._msg(`Enregistré : ${done.join(", ")}.`);
      this._renderButtons();
      setTimeout(() => this._load(), 1000);
    }

    _msg(text, err = false) {
      const m = this._$("#msg");
      m.textContent = text;
      m.classList.toggle("err", err);
    }
  }
  customElements.define("radiateur-planning-card", RadiateurPlanningCard);
  window.customCards = window.customCards || [];
  window.customCards.push({
    type: "radiateur-planning-card",
    name: "Planning radiateurs",
    description: "Grille semaine × heures, enregistrée dans Scheduler, avec conditions.",
  });
}
