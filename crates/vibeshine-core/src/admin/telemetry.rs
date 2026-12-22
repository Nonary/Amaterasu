use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Instant,
};
#[derive(Default)]
pub(super) struct Telemetry {
    last_cpu: Mutex<Option<(u64, u64)>>,
    network: Mutex<Option<NetworkSample>>,
}
struct NetworkSample {
    name: String,
    at: Instant,
    rx: u64,
    tx: u64,
}

fn sys_number(path: impl AsRef<Path>) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn default_interface() -> Option<String> {
    let routes = fs::read_to_string("/proc/net/route").ok()?;
    routes
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            (fields.get(1)? == &"00000000" && !fields[0].contains('/'))
                .then_some((fields.get(6)?.parse::<u32>().ok()?, fields[0]))
        })
        .min_by_key(|(metric, _)| *metric)
        .map(|(_, name)| name.to_owned())
}

fn cpu_temperature() -> Option<f64> {
    for hw in fs::read_dir("/sys/class/hwmon").ok()?.flatten() {
        let dir = hw.path();
        let name = fs::read_to_string(dir.join("name")).unwrap_or_default();
        if matches!(name.trim(), "coretemp" | "k10temp" | "cpu_thermal")
            && let Some(mc) = sys_number(dir.join("temp1_input"))
        {
            return Some(mc as f64 / 1000.0);
        }
    }
    None
}

pub(super) fn gpus() -> Vec<Value> {
    let mut result = vec![];
    let Ok(cards) = fs::read_dir("/sys/class/drm") else {
        return result;
    };
    for card in cards.flatten() {
        let name = card.file_name();
        if !name
            .to_str()
            .and_then(|n| n.strip_prefix("card"))
            .is_some_and(|suffix| suffix.parse::<u32>().is_ok())
        {
            continue;
        }
        let Ok(device) = card.path().join("device").canonicalize() else {
            continue;
        };
        let Ok(vendor) = fs::read_to_string(device.join("vendor")) else {
            continue;
        };
        let pci = device.file_name().unwrap_or_default().to_string_lossy();
        let info = fs::read_to_string(
            Path::new("/proc/driver/nvidia/gpus")
                .join(pci.as_ref())
                .join("information"),
        )
        .unwrap_or_default();
        let name = info
            .lines()
            .find_map(|line| line.strip_prefix("Model:"))
            .map(str::trim)
            .map(str::to_owned)
            .or_else(|| {
                fs::read_to_string(device.join("product_name"))
                    .ok()
                    .map(|s| s.trim().to_owned())
            })
            .unwrap_or_else(|| {
                format!(
                    "{} ({pci})",
                    match vendor.trim() {
                        "0x8086" => "Intel GPU",
                        "0x1002" => "AMD GPU",
                        "0x10de" => "NVIDIA GPU",
                        _ => "GPU",
                    }
                )
            });
        result.push(json!({"description":name,"pnp_id":pci,"vendor_id":u32::from_str_radix(vendor.trim().trim_start_matches("0x"),16).ok(),"dedicated_video_memory":sys_number(device.join("mem_info_vram_total"))}));
    }
    result
}
fn memory() -> (Option<u64>, Option<u64>) {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kib = |name: &str| {
        text.lines()
            .find_map(|s| s.strip_prefix(name))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    (kib("MemTotal:"), kib("MemAvailable:"))
}
impl Telemetry {
    pub fn info(&self) -> Value {
        let cpu = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let model = cpu
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim() == "model name")
            .map(|(_, v)| v.trim());
        let gpus = gpus();
        let adapter = gpus
            .iter()
            .find(|gpu| gpu["vendor_id"] != 0x8086)
            .or_else(|| gpus.first());
        let interface = default_interface();
        let speed = interface
            .as_ref()
            .and_then(|name| sys_number(Path::new("/sys/class/net").join(name).join("speed")));
        json!({"gpu_model":adapter.map(|g|&g["description"]),"vram_total_bytes":adapter.map(|g|&g["dedicated_video_memory"]),"net_interface":interface,"net_link_speed_mbps":speed,"cpu_model":model,"cpu_logical_cores":std::thread::available_parallelism().ok().map(|n|n.get()),"ram_total_bytes":memory().0})
    }
    pub fn snapshot(&self) -> Value {
        let data = fs::read_to_string("/proc/stat").unwrap_or_default();
        let cpu = data
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("cpu "))
            .and_then(|l| {
                let v = l
                    .split_whitespace()
                    .take(8)
                    .map(str::parse::<u64>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                let idle = v.get(3)?.saturating_add(*v.get(4)?);
                let total: u64 = v.iter().sum();
                let (prior, old_idle) = self.last_cpu.lock().unwrap().replace((total, idle))?;
                let duration = total.checked_sub(prior)?;
                (duration > 0)
                    .then(|| 100.0 * (1.0 - idle.saturating_sub(old_idle) as f64 / duration as f64))
            });
        let (total, available) = memory();
        let used = total.zip(available).map(|(t, a)| t.saturating_sub(a));
        let net = default_interface().and_then(|name| {
            let stats = PathBuf::from("/sys/class/net")
                .join(&name)
                .join("statistics");
            let rx = sys_number(stats.join("rx_bytes"))?;
            let tx = sys_number(stats.join("tx_bytes"))?;
            let at = Instant::now();
            let previous = self.network.lock().unwrap().replace(NetworkSample {
                name: name.clone(),
                rx,
                tx,
                at,
            })?;
            let elapsed = at.duration_since(previous.at).as_secs_f64();
            if name != previous.name || elapsed == 0.0 {
                return None;
            }
            Some((
                8.0 * rx.checked_sub(previous.rx)? as f64 / elapsed,
                8.0 * tx.checked_sub(previous.tx)? as f64 / elapsed,
            ))
        });
        json!({"cpu_temp_c":cpu_temperature(),"net_rx_bps":net.map(|n|n.0),"net_tx_bps":net.map(|n|n.1),"cpu_percent":cpu,"ram_used_bytes":used,"ram_total_bytes":total,"ram_percent":used.zip(total).filter(|(_,t)|*t>0).map(|(u,t)|100.0*u as f64/t as f64)})
    }
}
