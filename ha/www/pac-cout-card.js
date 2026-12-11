// Coût électrique du chauffage (PAC + résistance) : jour / semaine / mois / année scolaire (depuis le 1er sept).
// kWh lus dans les statistiques long terme (historique importé compris) x input_number.prix_kwh_edf.
const STATS = ['sensor.saunier_duval_civry_energie_electrique_chauffage_2', 'sensor.saunier_duval_civry_resistance_appoint_chauffage'];

class PacCoutCard extends HTMLElement {
  setConfig(c) { this.c = Object.assign({ prix: 'input_number.prix_kwh_edf', stats: STATS }, c); if (!this.shadowRoot) this.attachShadow({ mode: 'open' }); }
  getCardSize() { return 3; }
  getGridOptions() { return { columns: 'full', rows: 'auto' }; }
  set hass(h) {
    this._h = h;
    const p = h.states[this.c.prix]?.state;
    if (p !== this._p || !this._t || Date.now() - this._t > 10 * 60e3) { this._p = p; this._t = Date.now(); this.load(); }
  }
  async load() {
    const now = new Date();
    const d0 = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    const w0 = new Date(d0); w0.setDate(d0.getDate() - ((d0.getDay() + 6) % 7));
    const m0 = new Date(now.getFullYear(), now.getMonth(), 1);
    const y0 = new Date(now.getMonth() >= 8 ? now.getFullYear() : now.getFullYear() - 1, 8, 1);
    const ly0 = new Date(y0.getFullYear() - 1, 8, 1), lyNow = new Date(now); lyNow.setFullYear(now.getFullYear() - 1);
    try {
      const q = (start, end) => this._h.callWS({ type: 'recorder/statistics_during_period', start_time: start.toISOString(), end_time: end.toISOString(), statistic_ids: this.c.stats, period: 'day', types: ['change'] });
      const [r, rl] = await Promise.all([q(new Date(Math.min(y0, w0)), now), q(ly0, lyNow)]);
      const sum = (res, from) => Object.values(res).flat().filter((x) => x.start >= from.getTime() && x.change != null).reduce((a, x) => a + x.change, 0);
      this.v = { jour: sum(r, d0), semaine: sum(r, w0), mois: sum(r, m0), annee: sum(r, y0), anneePrec: sum(rl, ly0) };
      this.y0 = y0; this.err = null;
    } catch (e) { this.err = e.message || String(e); }
    this.render();
  }
  render() {
    const prix = parseFloat(this._p) || 0, v = this.v || {};
    const eur = (k) => (k * prix).toLocaleString('fr-FR', { style: 'currency', currency: 'EUR', maximumFractionDigits: k * prix >= 100 ? 0 : 2 });
    const kwh = (k) => `${Math.round(k).toLocaleString('fr-FR')} kWh`;
    const y = this.y0 ? this.y0.getFullYear() : '';
    const tiles = [['Aujourd\'hui', v.jour], ['Cette semaine', v.semaine], ['Ce mois', v.mois], [`Année scolaire ${y}–${y + 1}`, v.annee]];
    const delta = v.anneePrec > 0 ? (v.annee / v.anneePrec - 1) * 100 : null;
    this.shadowRoot.innerHTML = `<style>
      ha-card{padding:14px 16px;border-radius:18px}
      .hd{display:flex;justify-content:space-between;align-items:baseline;margin-bottom:10px}.t{font-size:15px;font-weight:500}.p{font-size:11px;opacity:.6}
      .g{display:grid;grid-template-columns:repeat(4,1fr);gap:10px}@media(max-width:700px){.g{grid-template-columns:repeat(2,1fr)}}
      .c{padding:12px 14px;border-radius:14px;background:linear-gradient(160deg,#ffb74d22,rgba(255,255,255,.03));border:1px solid #ffb74d44}
      .n{font-size:12px;opacity:.75}.e{font-size:26px;font-weight:600;color:#ffb74d;margin:4px 0 2px}.k{font-size:11px;opacity:.6}
      .d{font-size:11px;margin-top:3px}.err{color:#ef5350;font-size:12px}
    </style><ha-card>
      <div class="hd"><span class="t">💶 Coût électrique du chauffage</span><span class="p">PAC + résistance · ${prix.toLocaleString('fr-FR', { minimumFractionDigits: 4 })} €/kWh (Tarif Bleu)</span></div>
      ${this.err ? `<div class="err">${this.err}</div>` : `<div class="g">${tiles.map(([n, k], i) => `<div class="c"><div class="n">${n}</div><div class="e">${k == null ? '…' : eur(k)}</div><div class="k">${k == null ? '' : kwh(k)}</div>${i === 3 && delta != null ? `<div class="d" style="color:${delta <= 0 ? '#66bb6a' : '#ef5350'}">${delta <= 0 ? '▼' : '▲'} ${Math.abs(delta).toFixed(0)} % vs même date l'an dernier (${eur(v.anneePrec)})</div>` : ''}</div>`).join('')}</div>`}
      <div class="p" style="margin-top:8px">Au prix actuel, appliqué aussi aux périodes passées. Hors eau chaude et hors abonnement.</div>
    </ha-card>`;
  }
}
customElements.define('pac-cout-card', PacCoutCard);
window.customCards = window.customCards || [];
window.customCards.push({ type: 'pac-cout-card', name: 'Coût chauffage PAC' });
