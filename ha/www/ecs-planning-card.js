// Planning ECS (programme du VRC720) : frise + edition. Lit sensor.*planning_ecs (attributs lun..dim),
// ecrit via MQTT sr921/set/ecs_planning "<jour> HH:MM-HH:MM ..." (bridge sr921, b555).
const JOURS = [['lun', 'Lundi'], ['mar', 'Mardi'], ['mer', 'Mercredi'], ['jeu', 'Jeudi'], ['ven', 'Vendredi'], ['sam', 'Samedi'], ['dim', 'Dimanche']];
const mn = (s) => { const [h, m] = s.split(':').map(Number); return h * 60 + m; };

class EcsPlanningCard extends HTMLElement {
  setConfig(c) {
    this.c = Object.assign({ entity: 'sensor.saunier_duval_civry_planning_ecs', ballon: 'sensor.saunier_duval_civry_temperature_ballon_ecs', consigne: 'number.saunier_duval_civry_consigne_ecs' }, c);
    this.edit = null; this.msg = '';
    if (!this.shadowRoot) this.attachShadow({ mode: 'open' });
  }
  getCardSize() { return 6; }
  getGridOptions() { return { columns: 'full', rows: 'auto' }; }
  set hass(h) {
    this._h = h;
    const p = h.states[this.c.entity];
    const sig = JSON.stringify([p && p.attributes, h.states[this.c.ballon]?.state, h.states[this.c.consigne]?.state, new Date().getMinutes()]);
    if (this.edit || sig === this._sig) return;
    this._sig = sig; this.render();
  }
  prog() { const a = this._h.states[this.c.entity]?.attributes || {}; return Object.fromEntries(JOURS.map(([k]) => [k, (a[k] || []).slice()])); }

  render() {
    const h = this._h, p = h.states[this.c.entity];
    const now = new Date(), today = (now.getDay() + 6) % 7, nowM = now.getHours() * 60 + now.getMinutes();
    const prog = this.edit || this.prog();
    let actif = false;
    const rows = JOURS.map(([k, nom], i) => {
      const sl = prog[k] || [];
      const bars = sl.map((s) => {
        const [a, z] = s.split('-'); const l = mn(a) / 14.4, w = (mn(z) - mn(a)) / 14.4;
        if (i === today && nowM >= mn(a) && nowM < mn(z)) actif = true;
        const lab = w >= 9 ? `${a}–${z}` : `${a.slice(0, 2)}–${z.slice(0, 2)}h`;
        return `<div class="bar" style="left:${l}%;width:${w}%" title="${s}">${lab}</div>`;
      }).join('');
      const nowBar = i === today ? `<div class="now" style="left:${nowM / 14.4}%"></div>` : '';
      const ed = this.edit ? `<div class="ed">${sl.map((s, j) => { const [a, z] = s.split('-');
          return `<span class="slot"><input type="time" step="600" data-d="${k}" data-j="${j}" data-e="0" value="${a}"><span>→</span><input type="time" step="600" data-d="${k}" data-j="${j}" data-e="1" value="${z === '24:00' ? '23:59' : z}"><button class="x" data-del="${k}:${j}" title="Supprimer">✕</button></span>`; }).join('')}
          ${sl.length < 3 ? `<button class="add" data-add="${k}">+ créneau</button>` : ''}
          ${i === 0 ? `<button class="add" data-copy="1">Copier lundi sur tous les jours</button>` : ''}</div>` : '';
      return `<div class="row"><div class="day ${i === today ? 'today' : ''}">${nom}</div><div class="track">${bars}${nowBar}</div></div>${ed}`;
    }).join('');
    const ticks = [0, 3, 6, 9, 12, 15, 18, 21, 24].map((x) => `<span style="left:${x / 24 * 100}%">${x}h</span>`).join('');
    const b = h.states[this.c.ballon], c = h.states[this.c.consigne];
    const fr = (x) => (x && !isNaN(x.state) ? Number(x.state).toFixed(1).replace('.', ',').replace(',0', '') : '–');
    this.shadowRoot.innerHTML = `<style>
      ha-card{padding:16px 18px;border-radius:18px}
      .hd{display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;margin-bottom:10px}
      .t{font-size:15px;font-weight:500}.chips{display:flex;gap:6px;flex-wrap:wrap;font-size:12px}
      .chip{padding:3px 10px;border-radius:12px;background:rgba(255,255,255,.07)}.chip.on{background:#ff6b5a33;color:#ff9a8a}
      .row{display:flex;align-items:center;gap:10px;margin:4px 0}.day{width:78px;font-size:12px;opacity:.7}.day.today{opacity:1;font-weight:600}
      .track{position:relative;flex:1;height:26px;border-radius:8px;background:rgba(255,255,255,.05)}
      .bar{position:absolute;top:3px;bottom:3px;border-radius:6px;background:linear-gradient(90deg,#ff8a50,#ff5f6d);box-shadow:0 0 8px #ff6b5a55;display:flex;align-items:center;justify-content:center;font-size:10px;color:#fff;white-space:nowrap;overflow:hidden}
      .now{position:absolute;top:-2px;bottom:-2px;width:2px;background:#fff;box-shadow:0 0 6px #fff;border-radius:1px}
      .ticks{position:relative;height:14px;margin-left:88px}.ticks span{position:absolute;transform:translateX(-50%);font-size:10px;opacity:.5}
      .ed{display:flex;flex-wrap:wrap;gap:8px;margin:2px 0 10px 88px;align-items:center}
      .slot{display:inline-flex;align-items:center;gap:4px;padding:3px 6px;border-radius:10px;background:rgba(255,255,255,.06)}
      input[type=time]{background:transparent;color:var(--primary-text-color);border:1px solid rgba(255,255,255,.15);border-radius:6px;padding:2px 4px;font:inherit;font-size:12px;color-scheme:dark}
      button{font:inherit;font-size:12px;border:0;border-radius:14px;padding:5px 12px;cursor:pointer;background:rgba(255,255,255,.08);color:var(--primary-text-color)}
      button.x{padding:2px 7px;background:transparent;opacity:.6}button.add{background:transparent;border:1px dashed rgba(255,255,255,.25)}
      button.go{background:#ff6b5a;color:#fff;font-weight:600}
      .ft{display:flex;justify-content:space-between;align-items:center;gap:8px;margin-top:8px;font-size:11px;opacity:.85}.ft .n{opacity:.55}
      .msg{color:#ffb74d}
    </style><ha-card>
      <div class="hd"><div class="t">🚿 Production d'eau chaude</div>
        <div class="chips"><span class="chip">Ballon ${fr(b)} °C</span><span class="chip">Consigne ${fr(c)} °C</span>
        <span class="chip ${actif ? 'on' : ''}">${actif ? '● Plage active' : 'Hors plage'}</span>
        ${this.edit ? `<button data-cancel="1">Annuler</button><button class="go" data-save="1">Enregistrer</button>` : `<button data-edit="1">✎ Modifier</button>`}</div></div>
      ${p ? rows : '<div>Planning ECS indisponible (bridge sr921)</div>'}
      <div class="ticks">${ticks}</div>
      <div class="ft"><span class="n">Programme du régulateur VRC720 : il s'applique même sans HA. 3 créneaux max par jour, pas de 10 min.</span><span class="msg">${this.msg}</span></div>
    </ha-card>`;
    this.shadowRoot.querySelectorAll('button,input').forEach((el) => { el.onclick = el.tagName === 'BUTTON' ? (e) => this.act(e.currentTarget.dataset) : null; if (el.tagName === 'INPUT') el.onchange = (e) => this.setT(e.currentTarget); });
  }

  setT(el) {
    const { d, j, e } = el.dataset; const s = this.edit[d][j].split('-');
    let v = el.value || '00:00'; if (e === '1' && v === '23:59') v = '24:00';
    const [hh, mm] = v.split(':'); s[+e] = `${hh}:${String(Math.round(+mm / 10) * 10 % 60).padStart(2, '0')}`;
    this.edit[d][j] = s.join('-'); this.render();
  }
  act(ds) {
    if (ds.edit) { this.edit = this.prog(); this.msg = ''; }
    else if (ds.cancel) { this.edit = null; this.msg = ''; this._sig = null; }
    else if (ds.add) { const l = this.edit[ds.add]; const last = l.length ? mn(l[l.length - 1].split('-')[1]) : 360;
      const a = Math.min(last + 60, 22 * 60), f = (x) => `${String(Math.floor(x / 60)).padStart(2, '0')}:${String(x % 60).padStart(2, '0')}`;
      l.push(`${f(a)}-${f(Math.min(a + 120, 1440))}`); }
    else if (ds.del) { const [d, j] = ds.del.split(':'); this.edit[d].splice(+j, 1); }
    else if (ds.copy) { JOURS.forEach(([k]) => { this.edit[k] = this.edit.lun.slice(); }); }
    else if (ds.save) return this.save();
    this.render();
  }
  save() {
    const cur = this.prog(); const out = [];
    for (const [k, nom] of JOURS) {
      const l = this.edit[k].slice().sort((a, b) => mn(a) - mn(b));
      if (!l.length) { this.msg = `${nom} : au moins 1 créneau (le VRC720 n'accepte pas un jour vide)`; return this.render(); }
      let last = 0;
      for (const s of l) { const [a, z] = s.split('-').map(mn); if (a < last || z <= a) { this.msg = `${nom} : créneaux qui se chevauchent ou fin avant début`; return this.render(); } last = z; }
      if (JSON.stringify(l) !== JSON.stringify(cur[k])) out.push(`${k} ${l.join(' ')}`);
    }
    out.forEach((payload) => this._h.callService('mqtt', 'publish', { topic: 'sr921/set/ecs_planning', payload }));
    this.edit = null; this._sig = null;
    this.msg = out.length ? `Envoyé (${out.length} jour${out.length > 1 ? 's' : ''}) — relu sur la PAC d'ici ~1 min` : 'Aucun changement';
    this.render();
  }
}
customElements.define('ecs-planning-card', EcsPlanningCard);
window.customCards = window.customCards || [];
window.customCards.push({ type: 'ecs-planning-card', name: 'Planning ECS (VRC720)' });
