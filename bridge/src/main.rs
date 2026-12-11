// sr921-bridge: passive eBUS -> Home Assistant MQTT bridge for the Saunier Duval
// SR921 gateway. Eavesdrops the Vaillant stack's own D-Bus traffic (read-only for
// sensors), decodes eBUS telegrams, and publishes to MQTT with HA discovery.
// Also exposes two controls (heating mode, DHW setpoint) that write back through the
// Vaillant eBUS router (which arbitrates the bus) -- the heat curve is never touched.
// Zero dependencies: drives the on-device `busctl`, speaks just enough MQTT 3.1.1.
//
// Env: MQTT_HOST (127.0.0.1), MQTT_PORT (1883), MQTT_USER, MQTT_PASS, DEVICE_NAME,
//      SOURCE_CMD (default: busctl monitor of the eBUS router).

mod dbus;

use std::collections::HashSet;
use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

#[derive(Clone, Copy)]
enum Ty { Exp, Ulg, Uin, Sch }

struct Def {
    zz: u8, sb: u8, req: &'static str,
    key: &'static str, name: &'static str, unit: &'static str,
    dclass: &'static str, sclass: &'static str,
    ty: Ty, ign: usize, factor: f64,
}

// Heat-pump (HMU 0x08/0x76) registers from the community ebusd config.
static DEFS: &[Def] = &[
    Def{zz:0x08,sb:0x09,req:"5402005b0d",key:"elec_power",name:"Conso electrique",unit:"W",dclass:"power",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"5402005e0d",key:"heat_output",name:"Puissance chaleur",unit:"W",dclass:"power",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    // RunData b509 54 02 00 <id> -> float32 LE apres 4 octets d'echo (ebusd 08.hmu r_7). Interroges par poll_list.
    Def{zz:0x08,sb:0x09,req:"540200fc08",key:"pac_flow_temp",name:"Temperature depart PAC",unit:"°C",dclass:"temperature",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"5402000609",key:"pac_return_temp",name:"Temperature retour PAC",unit:"°C",dclass:"temperature",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"540200de08",key:"pac_air_inlet_temp",name:"Temperature air entree PAC",unit:"°C",dclass:"temperature",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"5402009808",key:"pac_comp_inlet_temp",name:"Temperature aspiration compresseur",unit:"°C",dclass:"temperature",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"540200a208",key:"pac_comp_outlet_temp",name:"Temperature refoulement compresseur",unit:"°C",dclass:"temperature",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"540200ac08",key:"pac_eev_outlet_temp",name:"Temperature sortie detendeur",unit:"°C",dclass:"temperature",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"5402006a09",key:"pac_high_pressure",name:"Haute pression",unit:"bar",dclass:"pressure",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"5402000d0a",key:"pac_comp_speed",name:"Vitesse compresseur",unit:"rps",dclass:"",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"540200470a",key:"pac_fan1_speed",name:"Vitesse ventilateur",unit:"rpm",dclass:"",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x09,req:"540200c509",key:"pac_pump_power",name:"Puissance circulateur",unit:"%",dclass:"",sclass:"measurement",ty:Ty::Exp,ign:4,factor:1.0},
    Def{zz:0x08,sb:0x1a,req:"05ff323c",key:"pac_building_flow",name:"Debit circuit chauffage",unit:"L/h",dclass:"",sclass:"measurement",ty:Ty::Uin,ign:3,factor:1.0},
    Def{zz:0x08,sb:0x1a,req:"05ff3200",key:"yield_hc_day",name:"Energie chauffage jour",unit:"kWh",dclass:"energy",sclass:"total_increasing",ty:Ty::Uin,ign:3,factor:10.0},
    Def{zz:0x08,sb:0x1a,req:"05ff3211",key:"cop_hc",name:"COP chauffage",unit:"",dclass:"",sclass:"measurement",ty:Ty::Uin,ign:3,factor:10.0},
    Def{zz:0x08,sb:0x1a,req:"05ff3217",key:"cop_hwc",name:"COP ECS",unit:"",dclass:"",sclass:"measurement",ty:Ty::Uin,ign:3,factor:10.0},
    Def{zz:0x08,sb:0x1a,req:"05ff3223",key:"therm_power",name:"Puissance thermique",unit:"kW",dclass:"power",sclass:"measurement",ty:Ty::Sch,ign:3,factor:10.0},
    Def{zz:0x08,sb:0x1a,req:"05ff3224",key:"elec_power_kw",name:"Puissance electrique",unit:"kW",dclass:"power",sclass:"measurement",ty:Ty::Sch,ign:3,factor:10.0},
    Def{zz:0x08,sb:0x1a,req:"05ff3400",key:"compressor_hours",name:"Heures compresseur",unit:"h",dclass:"duration",sclass:"total_increasing",ty:Ty::Uin,ign:3,factor:1.0},
    Def{zz:0x08,sb:0x1a,req:"05ff3401",key:"compressor_starts",name:"Demarrages compresseur",unit:"",dclass:"",sclass:"total_increasing",ty:Ty::Uin,ign:3,factor:1.0},
];

fn decode(ty: Ty, resp: &[u8], ign: usize, factor: f64) -> Option<f64> {
    let b = resp.get(ign..)?;
    let v = match ty {
        Ty::Exp => { if b.len()<4 {return None} let x=f32::from_le_bytes([b[0],b[1],b[2],b[3]]); if !x.is_finite() {return None} x as f64 }
        Ty::Ulg => { if b.len()<4 {return None} u32::from_le_bytes([b[0],b[1],b[2],b[3]]) as f64 }
        Ty::Uin => { if b.len()<2 {return None} let x=u16::from_le_bytes([b[0],b[1]]); if x==0xFFFF {return None} x as f64 }
        Ty::Sch => { if b.len()<2 {return None} let x=i16::from_le_bytes([b[0],b[1]]); if x==0x7FFF {return None} x as f64 }
    };
    Some(v / factor)
}

struct Hit { key: String, name: String, unit: String, dclass: String, sclass: String, value: f64 }

// Friendly names for 0x15 (sensoCOMFORT VRC720) b524 registers, keyed by the req[2..]
// index hex (ebusd 15.ctlv2). Unknown indexes fall back to a generic ctrl_<idx>.
fn ctrl_name(idx: &str) -> (String, &'static str, &'static str) {
    match idx {
        "00003900" => ("Pression d'eau".into(), "bar", "pressure"),
        "00007300" => ("Temperature exterieure".into(), "°C", "temperature"),
        "01000400" => ("Consigne ECS".into(), "°C", "temperature"),
        "01000500" => ("Temperature ballon ECS".into(), "°C", "temperature"),
        "02000800" => ("Temperature depart HC1".into(), "°C", "temperature"),
        "02000f00" => ("Courbe de chauffe HC1".into(), "", ""),
        "02001200" => ("Consigne depart min HC1".into(), "°C", "temperature"),
        "02001400" => ("Limite ete HC1".into(), "°C", "temperature"),
        "03010900" => ("Consigne reduite (nuit) Zone 2".into(), "°C", "temperature"),
        "03010f00" => ("Temperature piece Zone 2".into(), "°C", "temperature"),
        "03011400" => ("Consigne piece active Zone 2".into(), "°C", "temperature"),
        "03012200" => ("Consigne manuelle Zone 2".into(), "°C", "temperature"),
        "03012800" => ("Humidite Zone 2".into(), "%", "humidity"),
        "00000100" => ("Point bivalence ECS".into(), "°C", "temperature"),
        "00000200" => ("Chauffage continu (seuil ext)".into(), "°C", "temperature"),
        "00002200" => ("Point alternatif chauffage".into(), "°C", "temperature"),
        "00002300" => ("Point bivalence chauffage".into(), "°C", "temperature"),
        "00002600" => ("Temperature secours chauffage".into(), "°C", "temperature"),
        "00002700" => ("Hysteresis charge ballon".into(), "°C", "temperature"),
        "00002900" => ("Offset charge ballon".into(), "°C", "temperature"),
        "00004600" => ("Depart max ECS".into(), "°C", "temperature"),
        "00009500" => ("Temperature exterieure moyenne".into(), "°C", "temperature"),
        "0000a200" => ("Offset charge tampon".into(), "°C", "temperature"),
        "0000ef00" => ("Registre inconnu 0xEF".into(), "°C", "temperature"), // absent de 15.ctlv2
        "02000700" => ("Consigne depart HC1".into(), "°C", "temperature"),
        "02000a00" => ("Offset point de rosee HC1".into(), "°C", "temperature"),
        "02001000" => ("Depart max HC1".into(), "°C", "temperature"),
        "02010a00" => ("Offset point de rosee HC2".into(), "°C", "temperature"),
        "02010f00" => ("Courbe de chauffe HC2".into(), "", ""),
        "02011000" => ("Depart max HC2".into(), "°C", "temperature"),
        "02011200" => ("Consigne depart min HC2".into(), "°C", "temperature"),
        "02011400" => ("Limite ete HC2".into(), "°C", "temperature"),
        "03010500" => ("Consigne vacances Zone 2".into(), "°C", "temperature"),
        _ => (format!("ctrl_{}", idx), "°C", "temperature"),
    }
}

// Controller registers exposed as HA number entities (state = the sniffed sensor topic).
// (idx, name, min, max, step, mode) -- bounds tighter than ebusd 15.ctlv2 on purpose.
// Heating-circuit params use a box, not a slider, so the heat curve can't be dragged by accident.
static WRITABLE: &[(&str, &str, f32, f32, f32, &str)] = &[
    ("03012200", "Reglage consigne manuelle Zone 2", 5.0, 30.0, 0.5, "slider"),
    ("03010900", "Reglage consigne reduite Zone 2", 5.0, 30.0, 0.5, "slider"),
    ("02000f00", "Reglage courbe de chauffe HC1", 0.1, 4.0, 0.05, "box"),
    ("02001200", "Reglage depart min HC1", 15.0, 50.0, 1.0, "box"),
    ("02001000", "Reglage depart max HC1", 20.0, 75.0, 1.0, "box"),
    ("02001400", "Reglage limite ete HC1", 10.0, 30.0, 1.0, "box"),
    // Resistance d'appoint : autorisee seulement sous ces temperatures exterieures.
    ("00000100", "Point bivalence ECS", -20.0, 50.0, 1.0, "box"),
    ("00002300", "Point bivalence chauffage", -20.0, 30.0, 1.0, "box"),
    ("00002200", "Point alternatif chauffage", -21.0, 40.0, 1.0, "box"),
];

fn stat_name(src: u8, usage: u8) -> Option<&'static str> {
    Some(match (src, usage) {
        (2, 0) => "Energie environnement totale", (2, 3) => "Energie environnement chauffage", (2, 4) => "Energie environnement ECS",
        (3, 0) => "Energie electrique totale", (3, 3) => "Energie electrique chauffage", (3, 4) => "Energie electrique ECS",
        _ => return None,
    })
}

// Requests the dbus thread sends every POLL_SECS (the gateway itself never asks for
// the counters). Responses come back through the router and are decoded by the
// sniffing main loop like any other telegram.
const POLL_SECS: u64 = 60;
fn poll_list(with_timer: bool) -> Vec<(u8, u8, u8, Vec<u8>)> {
    let mut v = Vec::new();
    // Programme horaire ECS du VRC720 (b555 hwc timer): nb de creneaux/jour puis chaque creneau.
    // ponytail: 3 creneaux max/jour lus (limite de l'appli) ; monter si un jour en a plus.
    if with_timer {
        v.push((0x15, 0xb5, 0x55, vec![0xa4, 0, 2]));
        for day in 0..7u8 { for slot in 0..3u8 { v.push((0x15, 0xb5, 0x55, vec![0xa5, 0, 2, day, slot])); } }
    }
    for (src, usage) in [(2u8, 0u8), (2, 3), (2, 4), (3, 0), (3, 3), (3, 4)] {
        v.push((0x08, 0xb5, 0x16, vec![0x10, 0, 0xff, 0xff, src, usage, 0, 0]));
    }
    // Module interieur 0x76 (GeniaSet, resistance d'appoint) : electricite chauffage / ECS.
    for usage in [3u8, 4] { v.push((0x76, 0xb5, 0x16, vec![0x10, 0, 0xff, 0xff, 3, usage, 0, 0])); }
    // Controller (0x15) settings that HA can write: read back so HA shows the value really in place.
    for w in WRITABLE {
        let i: Vec<u8> = (0..4).filter_map(|k| u8::from_str_radix(&w.0[2*k..2*k+2], 16).ok()).collect();
        v.push((0x15, 0xb5, 0x24, [vec![2, 0], i].concat()));
    }
    // Hc1RoomTempModulation (influence de la sonde d'ambiance sur la loi d'eau), expose en select.
    v.push((0x15, 0xb5, 0x24, vec![2, 0, 2, 0, 0x15, 0]));
    // Anti-legionelle ECS : jour (HwcLegionellaDay 00 00 2b 00) et heure (HwcLegionellaTime 00 00 2a 00).
    v.push((0x15, 0xb5, 0x24, vec![2, 0, 0, 0, 0x2b, 0]));
    // Reglages ECS (lecture seule, journalises) : charge parallele, duree max de charge, temps de blocage, bivalence ECS.
    for i in [0x0a, 0x17, 0x18, 0x24] { v.push((0x15, 0xb5, 0x24, vec![2, 0, 0, 0, i, 0])); }
    v.push((0x15, 0xb5, 0x24, vec![2, 0, 0, 0, 0x2a, 0]));
    // Every heat-pump register of DEFS (RunData, live monitor, COP, compressor counters).
    for d in DEFS {
        let req = (0..d.req.len()).step_by(2).map(|i| u8::from_str_radix(&d.req[i..i+2], 16).unwrap()).collect();
        v.push((d.zz, 0xb5, d.sb, req));
    }
    v
}

fn poll_loop() {
    loop {
        match dbus::Bus::connect() {
            Ok(mut bus) => {
                eprintln!("[poll] client D-Bus enregistre aupres du routeur");
                let mut n = 0u32;
                let r: std::io::Result<()> = (|| loop {
                    let t0 = std::time::Instant::now();
                    let wait = Duration::from_secs(if n == 0 { 20 } else { POLL_SECS });
                    while t0.elapsed() < wait && !TIMER_NOW.load(std::sync::atomic::Ordering::Relaxed) { bus.pump(Duration::from_secs(2))?; }
                    for (zz, pb, sb, data) in poll_list(n % 10 == 0 || TIMER_NOW.swap(false, std::sync::atomic::Ordering::Relaxed)) {
                        bus.request(zz, pb, sb, &data)?;
                        bus.pump(Duration::from_secs(2))?;
                    }
                    n += 1;
                })();
                eprintln!("[poll] D-Bus perdu: {:?}", r.err());
            }
            Err(e) => eprintln!("[poll] D-Bus indisponible: {}", e),
        }
        thread::sleep(Duration::from_secs(30));
    }
}

// Split a response telegram's bytes into (zz, sb, req, resp).
fn parts(b: &[u8]) -> Option<(u8, u8, &[u8], &[u8])> {
    if b.len() < 6 { return None; }
    let (zz, sb, rnn) = (b[1], b[3], b[4] as usize);
    if 5 + rnn >= b.len() { return None; }
    let req = &b[5..5+rnn];
    let resp_nn = b[5+rnn] as usize;
    let resp = b.get(6+rnn..6+rnn+resp_nn)?;
    Some((zz, sb, req, resp))
}

fn decode_telegram(b: &[u8]) -> Vec<Hit> {
    let mut out = Vec::new();
    let (zz, sb, req, resp) = match parts(b) { Some(x) => x, None => return out };
    let reqhex: String = req.iter().map(|x| format!("{:02x}", x)).collect();

    for d in DEFS {
        if d.zz == zz && d.sb == sb && d.req == reqhex {
            if let Some(v) = decode(d.ty, resp, d.ign, d.factor).filter(|v| match d.unit { "°C" => (-50.0..180.0).contains(v), "L/h" => *v < 5000.0, "bar" | "%" | "rps" | "rpm" => (0.0..10000.0).contains(v), _ => true }) {
                let v = (v * 100.0).round() / 100.0;
                out.push(Hit{key:d.key.into(),name:d.name.into(),unit:d.unit.into(),dclass:d.dclass.into(),sclass:d.sclass.into(),value:v});
            }
        }
    }
    // b516 energy statistics, period=total: req 10 00 ff ff <src> <usage> 00 00,
    // resp = 7 ignored bytes + EXP in Wh (ebusd b516_inc). Polled by the dbus thread.
    // Only the heat pump (0x08) holds lifetime totals; the controller (0x15) answers near 0.
    if zz == 0x76 && sb == 0x16 && req.len() >= 6 && req[0] == 0x10 && req[1] == 0 && req[4] == 3 && resp.len() >= 11 {
        let x = f32::from_le_bytes([resp[7],resp[8],resp[9],resp[10]]);
        if x.is_finite() && x >= 0.0 && (req[5] == 3 || req[5] == 4) {
            let (k, n) = if req[5] == 3 { ("appoint_elec_chauffage", "Resistance appoint chauffage") } else { ("appoint_elec_ecs", "Resistance appoint ECS") };
            out.push(Hit{key:k.into(), name:n.into(), unit:"kWh".into(), dclass:"energy".into(), sclass:"total_increasing".into(), value:(x as f64/1000.0*100.0).round()/100.0});
        }
        return out;
    }
    if zz == 0x08 && sb == 0x16 && req.len() >= 6 && req[0] == 0x10 && req[1] == 0 && resp.len() >= 11 {
        let x = f32::from_le_bytes([resp[7],resp[8],resp[9],resp[10]]);
        if let Some(name) = stat_name(req[4], req[5]) {
            if x.is_finite() && x >= 0.0 {
                out.push(Hit{key:format!("{}_{}", if req[4] == 2 { "pac_env" } else { "pac_elec" }, match req[5] { 3 => "chauffage", 4 => "ecs", _ => "total" }), name:name.into(), unit:"kWh".into(), dclass:"energy".into(), sclass:"total_increasing".into(), value:(x as f64/1000.0*100.0).round()/100.0});
            }
        }
        return out;
    }
    // Controller 0x15 b524 register reads -> float32 LE at the tail.
    if zz == 0x15 && sb == 0x24 && req.len() >= 6 && req[0] == 2 && req[1] == 0 && resp.len() >= 4 {
        let idx: String = req[2..].iter().map(|b| format!("{:02x}", b)).collect();
        if ["00000a00", "00001700", "00001800", "00002400"].contains(&idx.as_str()) {
            eprintln!("[ecs-cfg] {} resp={:02x?}", idx, resp);
            return out;
        }
        if idx == "03010600" || idx == "02001500" || idx == "00002b00" || idx == "00002a00" || idx == "00002400" { return out; } // Z2OpMode -> exposed as the heat_mode select, not a sensor
        let t = &resp[resp.len()-4..];
        if t == [0xff,0xff,0xff,0x7f] || t == [0xff,0xff,0xff,0xff] { return out; } // invalid/absent
        let x = f32::from_le_bytes([t[0],t[1],t[2],t[3]]);
        if !x.is_finite() || x.abs() >= 1000.0 { return out; }
        let (name, unit, dclass) = ctrl_name(&idx);
        let named = !name.starts_with("ctrl_");
        // Hygiene: don't clutter HA with unused registers that sit at 0.
        if !named && x.abs() < 0.05 { return out; }
        out.push(Hit{key:format!("ctrl_{}", idx), name, unit:unit.into(), dclass:dclass.into(), sclass:"measurement".into(), value:(x as f64*100.0).round()/100.0});
    }
    out
}

// DHW timer (b555 hwc): counts a4 00 02 -> ign + 7 counts ; slot a5 00 02 d s -> ign + hh mm hh mm + ign2.
#[derive(Default)]
struct HwcTimer { counts: Option<[u8; 7]>, slots: [[Option<String>; 3]; 7] }
impl HwcTimer {
    // Returns true when the telegram updated the timer.
    fn feed(&mut self, b: &[u8]) -> bool {
        let (zz, sb, req, resp) = match parts(b) { Some(x) => x, None => return false };
        if zz != 0x15 || sb != 0x55 || req.len() < 3 || req[1] != 0 || req[2] != 2 { return false; }
        if req[0] == 0xa4 && resp.len() >= 8 {
            let mut c = [0u8; 7]; c.copy_from_slice(&resp[1..8]);
            if c.iter().all(|&x| x <= 12) { self.counts = Some(c); return true; }
        }
        if req[0] == 0xa5 && req.len() >= 5 && req[3] < 7 && req[4] < 3 && resp.len() >= 5 {
            let (h1, m1, h2, m2) = (resp[1], resp[2], resp[3], resp[4]);
            if h1 <= 24 && h2 <= 24 && m1 < 60 && m2 < 60 {
                self.slots[req[3] as usize][req[4] as usize] = Some(format!("{:02}:{:02}-{:02}:{:02}", h1, m1, h2, m2));
                return true;
            }
        }
        false
    }
    // {"lun":["05:30-07:00"],...} once counts and every counted slot are known.
    fn json(&self) -> Option<String> {
        let c = self.counts?;
        let jours = ["lun", "mar", "mer", "jeu", "ven", "sam", "dim"];
        let mut out = Vec::new();
        for d in 0..7 {
            let n = (c[d] as usize).min(3);
            let v: Option<Vec<String>> = (0..n).map(|i| self.slots[d][i].as_ref().map(|s| format!("\"{}\"", s))).collect();
            out.push(format!("\"{}\":[{}]", jours[d], v?.join(",")));
        }
        Some(format!("{{{}}}", out.join(",")))
    }
}

// Hc1RoomTempModulation (read 02 00 02 00 15 00, UIN) -> inactive / active / expanded.
fn room_mod_of(b: &[u8]) -> Option<&'static str> {
    let (zz, sb, req, resp) = parts(b)?;
    if zz == 0x15 && sb == 0x24 && req == [2,0,2,0,0x15,0] && resp.len() >= 6 {
        return Some(match resp[4] as u16 | ((resp[5] as u16) << 8) { 0=>"inactive", 1=>"active", 2=>"expanded", _=>return None });
    }
    None
}

// BackupBoiler (00 00 24 00, backmode2 UCH) : pour quoi la resistance d'appoint est autorisee.
const BACKUP_MODES: [&str; 4] = ["interdit", "chauffage", "ecs", "chauffage_et_ecs"];
const LEGIO_DAYS: [&str; 9] = ["off", "lun", "mar", "mer", "jeu", "ven", "sam", "dim", "tous_les_jours"];
// Anti-legionelle : (topic, valeur). Jour UIN (daysel2), heure HTI (hh mm ss) -> heure entiere.
fn legio_of(b: &[u8]) -> Option<(&'static str, String)> {
    let (zz, sb, req, resp) = parts(b)?;
    if zz != 0x15 || sb != 0x24 || req.len() != 6 || req[..4] != [2, 0, 0, 0] || req[5] != 0 { return None; }
    match req[4] {
        0x2b if resp.len() >= 6 => LEGIO_DAYS.get((resp[4] as u16 | (resp[5] as u16) << 8) as usize).map(|d| ("legio_day", d.to_string())),
        0x2a if resp.len() >= 6 && resp[4] < 24 && resp[5] < 60 => Some(("legio_hour", format!("{}", resp[4]))),
        0x24 if resp.len() >= 5 => BACKUP_MODES.get(resp[4] as usize).map(|m| ("backup_mode", m.to_string())),
        _ => None,
    }
}

// Zone 2 operating mode (Z2OpMode, read 02 00 03 01 06 00) -> text state for the select.
fn mode_of(b: &[u8]) -> Option<&'static str> {
    let (zz, sb, req, resp) = parts(b)?;
    if zz == 0x15 && sb == 0x24 && req == [2,0,3,1,6,0] && resp.len() >= 6 {
        let v = resp[4] as u16 | ((resp[5] as u16) << 8);
        return Some(match v { 0=>"off", 1=>"auto", 2=>"day", 3=>"night", _=>return None });
    }
    None
}

// ---- minimal MQTT 3.1.1 (CONNECT / PUBLISH / SUBSCRIBE) ----
struct Mqtt { host: String, port: u16, user: String, pass: String, client_id: String, s: Option<TcpStream> }

fn put_str(v: &mut Vec<u8>, s: &str) { v.extend_from_slice(&(s.len() as u16).to_be_bytes()); v.extend_from_slice(s.as_bytes()); }
fn put_len(v: &mut Vec<u8>, mut n: usize) { loop { let mut b=(n%128) as u8; n/=128; if n>0 {b|=0x80;} v.push(b); if n==0 {break;} } }

impl Mqtt {
    fn connect(&mut self) -> std::io::Result<()> {
        let mut s = TcpStream::connect((self.host.as_str(), self.port))?;
        s.set_nodelay(true).ok();
        s.set_write_timeout(Some(Duration::from_secs(10)))?;
        s.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut vh = vec![0u8,4]; vh.extend_from_slice(b"MQTT"); vh.push(4);
        let mut flags = 0x02u8; // clean session, keepalive 0
        if !self.user.is_empty() { flags |= 0x80; if !self.pass.is_empty() { flags |= 0x40; } }
        vh.push(flags); vh.extend_from_slice(&[0,0]);
        put_str(&mut vh, &self.client_id);
        if !self.user.is_empty() { put_str(&mut vh, &self.user); if !self.pass.is_empty() { put_str(&mut vh, &self.pass); } }
        let mut pkt = vec![0x10u8]; put_len(&mut pkt, vh.len()); pkt.extend_from_slice(&vh);
        s.write_all(&pkt)?;
        let mut ack = [0u8;4]; s.read_exact(&mut ack)?;
        if ack[3] != 0 { return Err(std::io::Error::new(std::io::ErrorKind::Other, format!("CONNACK rc={}", ack[3]))); }
        self.s = Some(s); Ok(())
    }
    fn publish(&mut self, topic: &str, payload: &str, retain: bool) -> std::io::Result<()> {
        for attempt in 0..2 {
            if self.s.is_none() { self.connect()?; }
            let mut vh = Vec::new(); put_str(&mut vh, topic); vh.extend_from_slice(payload.as_bytes());
            let mut pkt = vec![0x30u8 | if retain {1} else {0}]; put_len(&mut pkt, vh.len()); pkt.extend_from_slice(&vh);
            match self.s.as_mut().unwrap().write_all(&pkt) {
                Ok(()) => return Ok(()),
                Err(e) => { self.s = None; if attempt == 1 { return Err(e); } }
            }
        }
        Ok(())
    }
    fn subscribe(&mut self, topic: &str, pid: u16) -> std::io::Result<()> {
        let mut vh = Vec::new(); vh.extend_from_slice(&pid.to_be_bytes()); put_str(&mut vh, topic); vh.push(0);
        let mut pkt = vec![0x82u8]; put_len(&mut pkt, vh.len()); pkt.extend_from_slice(&vh);
        self.s.as_mut().unwrap().write_all(&pkt)
    }
    // Read one MQTT packet; return Some((topic,payload)) for a PUBLISH, else None.
    fn read_packet(&mut self) -> std::io::Result<Option<(String, String)>> {
        let s = self.s.as_mut().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotConnected, "no conn"))?;
        let mut h = [0u8;1]; s.read_exact(&mut h)?;
        let mut mult = 1usize; let mut len = 0usize;
        loop { let mut b=[0u8;1]; s.read_exact(&mut b)?; len += (b[0]&0x7f) as usize * mult; if b[0]&0x80==0 {break} mult*=128; if mult>2097152 {break} }
        let mut body = vec![0u8; len]; s.read_exact(&mut body)?;
        if h[0] & 0xF0 == 0x30 {
            if body.len() < 2 { return Ok(None); }
            let tl = ((body[0] as usize)<<8) | body[1] as usize;
            let qos = (h[0]>>1) & 3;
            let mut off = 2 + tl;
            if qos > 0 { off += 2; } // packet id
            if body.len() < off { return Ok(None); }
            let topic = String::from_utf8_lossy(&body[2..2+tl]).to_string();
            let payload = String::from_utf8_lossy(&body[off..]).to_string();
            return Ok(Some((topic, payload)));
        }
        Ok(None)
    }
}

fn device_json(device: &str) -> String {
    format!("\"dev\":{{\"ids\":[\"sr921\"],\"name\":\"{}\",\"mf\":\"Saunier Duval\",\"mdl\":\"GeniaSet Mono / SR921\"}}", device)
}

fn config_json(h: &Hit, device: &str) -> String {
    let mut j = format!("{{\"name\":\"{}\",\"stat_t\":\"sr921/{}\",\"uniq_id\":\"sr921_{}\",{}", h.name, h.key, h.key, device_json(device));
    if !h.unit.is_empty()   { j += &format!(",\"unit_of_meas\":\"{}\"", h.unit); }
    if !h.dclass.is_empty() { j += &format!(",\"dev_cla\":\"{}\"", h.dclass); }
    if !h.sclass.is_empty() { j += &format!(",\"stat_cla\":\"{}\"", h.sclass); }
    j.push('}'); j
}

fn fmt_val(v: f64) -> String { if v == v.trunc() { format!("{}", v as i64) } else { format!("{:.2}", v) } }

fn bytes_of(block: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for line in block.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("BYTE ") {
            if let Ok(n) = rest.trim_end_matches(';').trim().parse::<u16>() { out.push(n as u8); }
        }
    }
    out
}

// ---- write path: inject an eBUS telegram through the Vaillant router (it arbitrates
// the bus). Reads/writes always go via the router; we never become a 2nd bus master. ----
fn write_telegram(data: &[u8]) { write_sb(0x24, data) }
fn write_sb(sb: u8, data: &[u8]) {
    let mut args: Vec<String> = ["call","de.vaillant.ebus_router","/","de.vaillant.havai_os.ebus_router.client_to_router","send_outbound_request","yyyyyayb","241","21","181"]
        .iter().map(|s| s.to_string()).collect();
    args.push(sb.to_string());
    args.push(data.len().to_string());   // NN (5th byte of the telegram)
    args.push(data.len().to_string());   // array element count
    for b in data { args.push(b.to_string()); }
    args.push("false".into());
    match Command::new("busctl").args(&args).output() {
        Ok(o) => eprintln!("[write] data={:?} -> {}{}", data, String::from_utf8_lossy(&o.stdout).trim(), String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => eprintln!("[write] busctl error: {}", e),
    }
}

static TIMER_NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// "mar 06:00-10:30 17:00-21:00" -> (1, [(6,0,10,30),(17,0,21,0)]) ; creneaux tries, sans chevauchement, pas de 10 min.
fn parse_ecs_day(p: &str) -> Option<(u8, Vec<(u8, u8, u8, u8)>)> {
    let mut it = p.split_whitespace();
    let d = it.next()?;
    let day = ["lun", "mar", "mer", "jeu", "ven", "sam", "dim"].iter().position(|x| *x == d).map(|x| x as u8).or_else(|| d.parse().ok())?;
    if day > 6 { return None; }
    let hm = |s: &str| -> Option<(u8, u8)> { let (h, m) = s.split_once(':')?; let (h, m): (u8, u8) = (h.parse().ok()?, m.parse().ok()?); (h <= 24 && m < 60 && m % 10 == 0 && (h < 24 || m == 0)).then_some((h, m)) };
    let mut v = Vec::new();
    for t in it { let (a, z) = t.split_once('-')?; let (a, z) = (hm(a)?, hm(z)?); v.push((a.0, a.1, z.0, z.1)); }
    if v.is_empty() || v.len() > 3 { return None; }
    let mins = |h: u8, m: u8| h as u16 * 60 + m as u16;
    let mut last = 0u16;
    for &(h1, m1, h2, m2) in &v { let (a, z) = (mins(h1, m1), mins(h2, m2)); if a < last || z <= a { return None; } last = z; }
    Some((day, v))
}

fn handle_command(topic: &str, payload: &str) {
    let p = payload.trim();
    match topic {
        "sr921/set/heat_mode" => {
            let v: u8 = match p {
                "off" => 0, "auto" => 1, "day" => 2, "night" => 3,
                _ => match p.parse::<u8>() { Ok(n) if n <= 3 => n, _ => { eprintln!("[cmd] heat_mode rejete: {}", p); return; } },
            };
            eprintln!("[cmd] heat_mode -> {} ({})", p, v);
            write_telegram(&[2, 1, 3, 1, 6, 0, v, 0]); // Z2OpMode write, UIN LE
        }
        "sr921/set/dhw_setpoint" => {
            match p.parse::<f32>() {
                Ok(mut f) => {
                    if f < 30.0 { f = 30.0; } if f > 60.0 { f = 60.0; } // clamp
                    let b = f.to_le_bytes();
                    eprintln!("[cmd] dhw_setpoint -> {}", f);
                    write_telegram(&[2, 1, 1, 0, 4, 0, b[0], b[1], b[2], b[3]]); // HwcTempDesired write, EXP
                }
                Err(_) => eprintln!("[cmd] dhw_setpoint rejete: {}", p),
            }
        }
        t if t.starts_with("sr921/set/ctrl_") => {
            let idx = &t["sr921/set/ctrl_".len()..];
            let Some(&(_, name, lo, hi, _, _)) = WRITABLE.iter().find(|w| w.0 == idx) else { return; };
            let Ok(f) = p.parse::<f32>() else { eprintln!("[cmd] {} rejete: {}", name, p); return; };
            let f = f.clamp(lo, hi);
            let i: Vec<u8> = (0..4).filter_map(|k| u8::from_str_radix(&idx[2*k..2*k+2], 16).ok()).collect();
            if i.len() != 4 { return; }
            let b = f.to_le_bytes();
            eprintln!("[cmd] {} -> {}", name, f);
            write_telegram(&[2, 1, i[0], i[1], i[2], i[3], b[0], b[1], b[2], b[3]]);
        }
        "sr921/set/room_mod" => {
            let v: u8 = match p { "inactive" => 0, "active" => 1, "expanded" => 2, _ => { eprintln!("[cmd] room_mod rejete: {}", p); return; } };
            eprintln!("[cmd] room_mod -> {} ({})", p, v);
            write_telegram(&[2, 1, 2, 0, 0x15, 0, v, 0]); // Hc1RoomTempModulation write, UIN LE
        }
        "sr921/set/legio_day" => {
            let Some(v) = LEGIO_DAYS.iter().position(|d| *d == p) else { eprintln!("[cmd] legio_day rejete: {}", p); return; };
            eprintln!("[cmd] legio_day -> {} ({})", p, v);
            write_telegram(&[2, 1, 0, 0, 0x2b, 0, v as u8, 0]);
        }
        "sr921/set/legio_hour" => {
            let Some(h) = p.parse::<f32>().ok().map(|f| f as u8).filter(|h| *h < 24) else { eprintln!("[cmd] legio_hour rejete: {}", p); return; };
            eprintln!("[cmd] legio_hour -> {}h00", h);
            write_telegram(&[2, 1, 0, 0, 0x2a, 0, h, 0, 0]);
        }
        "sr921/set/backup_mode" => {
            let Some(v) = BACKUP_MODES.iter().position(|m| *m == p) else { eprintln!("[cmd] backup_mode rejete: {}", p); return; };
            eprintln!("[cmd] backup_mode -> {} ({})", p, v);
            write_telegram(&[2, 1, 0, 0, 0x24, 0, v as u8]);
        }
        "sr921/set/ecs_charge" => {
            // HwcSFMode (b524 01 00 0d 00, UCH) : 6 = charge unique du ballon jusqu'a la consigne, 0 = auto
            let v = if p == "OFF" { 0 } else { 6 };
            eprintln!("[cmd] ecs_charge -> {}", v);
            write_telegram(&[2, 1, 1, 0, 0x0d, 0, v]);
        }
        "sr921/set/ecs_planning" => {
            // "<jour> HH:MM-HH:MM ..." (jour = lun..dim ou 0..6), 1 a 3 creneaux -> b555 a6 00 02 <jour> <i> <n> hh mm hh mm ff ff
            match parse_ecs_day(p) {
                Some((day, slots)) => {
                    eprintln!("[cmd] ecs_planning jour {} -> {:?}", day, slots);
                    for (i, (h1, m1, h2, m2)) in slots.iter().enumerate() {
                        write_sb(0x55, &[0xa6, 0, 2, day, i as u8, slots.len() as u8, *h1, *m1, *h2, *m2, 0xff, 0xff]);
                        thread::sleep(Duration::from_millis(300));
                    }
                    thread::sleep(Duration::from_secs(5)); // laisser le VRC720 appliquer avant relecture
                    TIMER_NOW.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                None => eprintln!("[cmd] ecs_planning rejete: {}", p),
            }
        }
        "sr921/set/block_app" => {
            // flag read by firmware/blockapp (LD_PRELOAD in vg-binding_tli): drops app writes
            let r = if p == "ON" { std::fs::write(BLOCK_FLAG, b"") } else { std::fs::remove_file(BLOCK_FLAG).or(Ok(())) };
            eprintln!("[cmd] block_app -> {} ({:?})", p, r);
        }
        _ => {}
    }
}

const BLOCK_FLAG: &str = "/var/sr921-block-app";
fn block_state() -> &'static str { if std::path::Path::new(BLOCK_FLAG).exists() { "ON" } else { "OFF" } }

fn command_loop(host: String, port: u16, user: String, pass: String) {
    loop {
        let mut m = Mqtt { host: host.clone(), port, user: user.clone(), pass: pass.clone(), client_id: "sr921-bridge-cmd".into(), s: None };
        if m.connect().is_err() { thread::sleep(Duration::from_secs(5)); continue; }
        if let Some(s) = m.s.as_ref() { let _ = s.set_read_timeout(None); } // block for commands
        let _ = m.subscribe("sr921/set/#", 1);
        let _ = m.publish("sr921/block_app", block_state(), true);
        eprintln!("[cmd] abonne aux commandes");
        loop {
            match m.read_packet() {
                Ok(Some((t, p))) => {
                    handle_command(&t, &p);
                    if t == "sr921/set/block_app" { let _ = m.publish("sr921/block_app", block_state(), true); }
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
        thread::sleep(Duration::from_secs(3));
    }
}

fn main() {
    let host = env::var("MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = env::var("MQTT_PORT").ok().and_then(|s| s.parse().ok()).unwrap_or(1883);
    let user = env::var("MQTT_USER").unwrap_or_default();
    let pass = env::var("MQTT_PASS").unwrap_or_default();
    let device = env::var("DEVICE_NAME").unwrap_or_else(|_| "Saunier Duval Heat Pump".into());
    let source = env::var("SOURCE_CMD").unwrap_or_else(|_| "busctl monitor de.vaillant.ebus_router de.vaillant.ebusclient_agent".into());

    // energy counters poller (registered D-Bus client of the eBUS router)
    thread::spawn(poll_loop);

    // command listener (own MQTT connection / client id)
    { let (h,u,p)=(host.clone(),user.clone(),pass.clone()); thread::spawn(move || command_loop(h, port, u, p)); }

    let mut mqtt = Mqtt { host: host.clone(), port, user, pass, client_id: "sr921-bridge".into(), s: None };
    let publish = match mqtt.connect() {
        Ok(()) => { eprintln!("[bridge] MQTT connecte a {}:{}", host, port); true }
        Err(e) => { eprintln!("[bridge] MQTT indisponible ({}), mode log-seul", e); false }
    };
    if publish {
        // control entities (discovery), published once at startup
        let sel = format!("{{\"name\":\"Mode chauffage\",\"stat_t\":\"sr921/heat_mode\",\"cmd_t\":\"sr921/set/heat_mode\",\"options\":[\"off\",\"auto\",\"day\",\"night\"],\"uniq_id\":\"sr921_heat_mode\",{}}}", device_json(&device));
        let _ = mqtt.publish("homeassistant/select/sr921/heat_mode/config", &sel, true);
        let num = format!("{{\"name\":\"Consigne ECS\",\"stat_t\":\"sr921/ctrl_01000400\",\"cmd_t\":\"sr921/set/dhw_setpoint\",\"min\":30,\"max\":60,\"step\":1,\"unit_of_meas\":\"°C\",\"dev_cla\":\"temperature\",\"uniq_id\":\"sr921_dhw_setpoint\",{}}}", device_json(&device));
        let _ = mqtt.publish("homeassistant/number/sr921/dhw_setpoint/config", &num, true);
        let rm = format!("{{\"name\":\"Influence piece HC1\",\"stat_t\":\"sr921/room_mod\",\"cmd_t\":\"sr921/set/room_mod\",\"options\":[\"inactive\",\"active\",\"expanded\"],\"icon\":\"mdi:home-thermometer\",\"uniq_id\":\"sr921_room_mod\",{}}}", device_json(&device));
        let _ = mqtt.publish("homeassistant/select/sr921/room_mod/config", &rm, true);
        let ld = format!("{{\"name\":\"Anti-legionelle jour\",\"stat_t\":\"sr921/legio_day\",\"cmd_t\":\"sr921/set/legio_day\",\"options\":[\"off\",\"lun\",\"mar\",\"mer\",\"jeu\",\"ven\",\"sam\",\"dim\",\"tous_les_jours\"],\"icon\":\"mdi:bacteria-outline\",\"uniq_id\":\"sr921_legio_day\",{}}}", device_json(&device));
        let _ = mqtt.publish("homeassistant/select/sr921/legio_day/config", &ld, true);
        let lh = format!("{{\"name\":\"Anti-legionelle heure\",\"stat_t\":\"sr921/legio_hour\",\"cmd_t\":\"sr921/set/legio_hour\",\"min\":0,\"max\":23,\"step\":1,\"mode\":\"box\",\"unit_of_meas\":\"h\",\"icon\":\"mdi:clock-outline\",\"uniq_id\":\"sr921_legio_hour\",{}}}", device_json(&device));
        let _ = mqtt.publish("homeassistant/number/sr921/legio_hour/config", &lh, true);
        let bk = format!("{{\"name\":\"Resistance appoint autorisee pour\",\"stat_t\":\"sr921/backup_mode\",\"cmd_t\":\"sr921/set/backup_mode\",\"options\":[\"interdit\",\"chauffage\",\"ecs\",\"chauffage_et_ecs\"],\"icon\":\"mdi:heating-coil\",\"uniq_id\":\"sr921_backup_mode\",{}}}", device_json(&device));
        let _ = mqtt.publish("homeassistant/select/sr921/backup_mode/config", &bk, true);
        let bt = format!("{{\"name\":\"Charge ECS unique\",\"cmd_t\":\"sr921/set/ecs_charge\",\"payload_press\":\"ON\",\"icon\":\"mdi:water-boiler-alert\",\"uniq_id\":\"sr921_ecs_charge\",{}}}", device_json(&device));
        let _ = mqtt.publish("homeassistant/button/sr921/ecs_charge/config", &bt, true);
        let sw = format!("{{\"name\":\"Bloquer ecritures appli MiGo Link\",\"stat_t\":\"sr921/block_app\",\"cmd_t\":\"sr921/set/block_app\",\"icon\":\"mdi:cellphone-lock\",\"uniq_id\":\"sr921_block_app\",{}}}", device_json(&device));
        let _ = mqtt.publish("homeassistant/switch/sr921/block_app/config", &sw, true);
        for (idx, name, lo, hi, step, mode) in WRITABLE {
            let (unit, dc) = if idx.ends_with("0f00") { ("", "") } else { ("°C", "temperature") };
            let mut n = format!("{{\"name\":\"{}\",\"stat_t\":\"sr921/ctrl_{}\",\"cmd_t\":\"sr921/set/ctrl_{}\",\"min\":{},\"max\":{},\"step\":{},\"mode\":\"{}\",\"uniq_id\":\"sr921_set_{}\",{}", name, idx, idx, lo, hi, step, mode, idx, device_json(&device));
            if !unit.is_empty() { n += &format!(",\"unit_of_meas\":\"{}\",\"dev_cla\":\"{}\"", unit, dc); }
            n.push('}');
            let _ = mqtt.publish(&format!("homeassistant/number/sr921/set_{}/config", idx), &n, true);
        }
    }

    let mut child = Command::new("sh").arg("-c").arg(&source).stdout(Stdio::piped()).spawn().expect("spawn source");
    let rdr = BufReader::new(child.stdout.take().unwrap());
    let mut seen: HashSet<String> = HashSet::new();
    let mut block = String::new();
    let mut timer = HwcTimer::default();
    let mut timer_sent = String::new();

    let mut handle = |block: &str, mqtt: &mut Mqtt, seen: &mut HashSet<String>| {
        if !block.contains("send_outbound_response") { return; }
        let bytes = bytes_of(block);
        if timer.feed(&bytes) {
            if let Some(j) = timer.json() {
                if j != timer_sent {
                    eprintln!("[val] planning ECS = {}", j);
                    if publish {
                        let cfg = format!("{{\"name\":\"Planning ECS\",\"stat_t\":\"sr921/ecs_planning\",\"val_tpl\":\"{{{{ value_json.values() | map('join', ' ') | join(' | ') | truncate(250) }}}}\",\"json_attr_t\":\"sr921/ecs_planning\",\"icon\":\"mdi:water-boiler-auto\",\"uniq_id\":\"sr921_ecs_planning\",{}}}", device_json(&device));
                        let _ = mqtt.publish("homeassistant/sensor/sr921/ecs_planning/config", &cfg, true);
                        let _ = mqtt.publish("sr921/ecs_planning", &j, true);
                    }
                    timer_sent = j;
                }
            }
            return;
        }
        if bytes.len() > 4 && bytes[1] == 0x15 && bytes[3] == 0x55 && bytes.get(5) == Some(&0xa6) {
            eprintln!("[raw55] {}", bytes.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" "));
        }
        let hits = decode_telegram(&bytes);
        if hits.is_empty() && bytes.len() > 4 && bytes[2] == 0xb5 && (bytes[3] == 0x16 || bytes[3] == 0x1a) {
            eprintln!("[raw] {}", bytes.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" "));
        }
        for h in hits {
            eprintln!("[val] {:<26} = {} {}", h.key, fmt_val(h.value), h.unit);
            if !publish { continue; }
            if seen.insert(h.key.clone()) {
                let _ = mqtt.publish(&format!("homeassistant/sensor/sr921/{}/config", h.key), &config_json(&h, &device), true);
            }
            let _ = mqtt.publish(&format!("sr921/{}", h.key), &fmt_val(h.value), true);
        }
        if let Some((k, v)) = legio_of(&bytes) {
            eprintln!("[val] {:<26} = {}  (raw {:02x?})", k, v, &bytes[bytes.len().saturating_sub(5)..]);
            if publish { let _ = mqtt.publish(&format!("sr921/{}", k), &v, true); }
        }
        if let Some(m) = room_mod_of(&bytes) {
            eprintln!("[val] room_mod                  = {}", m);
            if publish { let _ = mqtt.publish("sr921/room_mod", m, true); }
        }
        if let Some(mode) = mode_of(&bytes) {
            eprintln!("[val] heat_mode                 = {}", mode);
            if publish { let _ = mqtt.publish("sr921/heat_mode", mode, true); }
        }
    };

    for line in rdr.lines() {
        let line = match line { Ok(l) => l, Err(_) => break };
        if line.starts_with("> ") && !block.is_empty() { handle(&block, &mut mqtt, &mut seen); block.clear(); }
        block.push_str(&line); block.push('\n');
    }
    handle(&block, &mut mqtt, &mut seen);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decodes_and_modes() {
        // 0x08 b509 5402005b0d -> electric power 10.4 W
        let tg = [0xf1,0x08,0xb5,0x09,0x05,0x54,0x02,0x00,0x5b,0x0d, 0x08,0x02,0x01,0x5b,0x0d,0x66,0x66,0x26,0x41];
        let hits = decode_telegram(&tg);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].key, "elec_power");
        assert!((hits[0].value - 10.4).abs() < 0.01);
        // controller 0x15 b524 020003012200 -> 20.0 named "Consigne jour Zone 2"
        let c = [0xf1,0x15,0xb5,0x24,0x06,0x02,0x00,0x03,0x01,0x22,0x00, 0x08,0x02,0x03,0x22,0x00,0x00,0x00,0xa0,0x41];
        let hc = decode_telegram(&c);
        assert_eq!(hc.len(), 1);
        assert_eq!(hc[0].key, "ctrl_03012200");
        assert_eq!(hc[0].name, "Consigne manuelle Zone 2");
        // unnamed register sitting at 0 is suppressed (hygiene)
        let z = [0xf1,0x15,0xb5,0x24,0x06,0x02,0x00,0x02,0x00,0x1a,0x00, 0x08,0x02,0x02,0x1a,0x00,0x00,0x00,0x00,0x00];
        assert_eq!(decode_telegram(&z).len(), 0);
        // Z2OpMode read 020003010600 -> "off", and not a sensor
        let m = [0xf1,0x15,0xb5,0x24,0x06,0x02,0x00,0x03,0x01,0x06,0x00, 0x06,0x03,0x03,0x06,0x00,0x00,0x00];
        assert_eq!(decode_telegram(&m).len(), 0);
        assert_eq!(mode_of(&m), Some("off"));
        let r = [0xf1,0x15,0xb5,0x24,0x06,0x02,0x00,0x02,0x00,0x15,0x00, 0x06,0x02,0x00,0x15,0x00,0x01,0x00];
        assert_eq!(room_mod_of(&r), Some("active"));
        let l = [0xf1,0x15,0xb5,0x24,0x06,0x02,0x00,0x00,0x00,0x2b,0x00, 0x06,0x00,0x00,0x2b,0x00,0x07,0x00];
        assert_eq!(legio_of(&l), Some(("legio_day", "dim".to_string())));
        let lt = [0xf1,0x15,0xb5,0x24,0x06,0x02,0x00,0x00,0x00,0x2a,0x00, 0x07,0x00,0x00,0x2a,0x00,0x0e,0x00,0x00];
        assert_eq!(legio_of(&lt), Some(("legio_hour", "14".to_string())));
        let bk = [0xf1,0x15,0xb5,0x24,0x06,0x02,0x00,0x00,0x00,0x24,0x00, 0x05,0x00,0x00,0x24,0x00,0x02];
        assert_eq!(legio_of(&bk), Some(("backup_mode", "ecs".to_string())));
        assert_eq!(decode_telegram(&bk).len(), 0);
        assert_eq!(decode_telegram(&r).len(), 0);
        // b516 total electric energy for heating from the heat pump: 1234.5 Wh -> 1.23 kWh
        let w = 1234.5f32.to_le_bytes();
        let e = [0xf1,0x08,0xb5,0x16,0x08,0x10,0x00,0xff,0xff,0x03,0x03,0x00,0x00, 0x0b,0x00,0x00,0x00,0x00,0x00,0x00,0x00,w[0],w[1],w[2],w[3]];
        let he = decode_telegram(&e);
        assert_eq!(he.len(), 1);
        assert_eq!((he[0].key.as_str(), he[0].name.as_str(), he[0].sclass.as_str()), ("pac_elec_chauffage", "Energie electrique chauffage", "total_increasing"));
        assert!((he[0].value - 1.23).abs() < 0.001);
        // DHW timer: counts then monday slot 0 = 05:30-07:00, other days empty
        let mut t = HwcTimer::default();
        assert!(t.feed(&[0xf1,0x15,0xb5,0x55,0x03,0xa4,0x00,0x02, 0x09,0x00,1,0,0,0,0,0,0,0x00]));
        assert_eq!(t.json(), None);
        assert!(t.feed(&[0xf1,0x15,0xb5,0x55,0x05,0xa5,0x00,0x02,0x00,0x00, 0x07,0x00,5,30,7,0,0,0]));
        assert_eq!(parse_ecs_day("mar 06:00-10:30 17:00-21:00"), Some((1, vec![(6,0,10,30),(17,0,21,0)])));
        assert_eq!(parse_ecs_day("6 13:00-24:00"), Some((6, vec![(13,0,24,0)])));
        assert_eq!(parse_ecs_day("lun 17:00-21:00 06:00-10:30"), None); // non trie
        assert_eq!(parse_ecs_day("lun 06:05-07:00"), None);
        assert_eq!(parse_ecs_day("lun"), None);
        assert_eq!(t.json().unwrap(), r#"{"lun":["05:30-07:00"],"mar":[],"mer":[],"jeu":[],"ven":[],"sam":[],"dim":[]}"#);
    }
}
