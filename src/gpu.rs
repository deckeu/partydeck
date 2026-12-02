//! GPU detection and per-instance GPU selection.

use std::fs;
use std::process::Command;

#[derive(Clone, Debug)]
pub struct Gpu {
    /// Human-readable name, e.g. "NVIDIA GeForce RTX 5080"
    pub name: String,
    pub vendor: u16,
    pub device: u16,
    /// PCI address, e.g. "0000:01:00.0"
    pub pci_slot: String,
    /// Whether firmware used this GPU for the boot display
    pub primary: bool,
}

const VENDOR_NVIDIA: u16 = 0x10de;

impl Gpu {
    /// "vendor:device" in the form gamescope's --prefer-vk-device and Mesa expect
    pub fn vk_id(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor, self.device)
    }

    pub fn label(&self) -> String {
        if self.primary {
            format!("{} (primary)", self.name)
        } else {
            self.name.clone()
        }
    }

    /// Environment variables that make Vulkan, OpenGL and DXVK/VKD3D (via Proton)
    /// render on this GPU.
    pub fn env(&self) -> Vec<(String, String)> {
        let mut env = vec![
            ("MESA_VK_DEVICE_SELECT".to_string(), self.vk_id()),
            ("MESA_VK_DEVICE_SELECT_FORCE_DEFAULT_DEVICE".to_string(), "1".to_string()),
        ];
        if self.vendor == VENDOR_NVIDIA {
            env.push(("__NV_PRIME_RENDER_OFFLOAD".into(), "1".into()));
            env.push(("__GLX_VENDOR_LIBRARY_NAME".into(), "nvidia".into()));
            env.push(("__VK_LAYER_NV_optimus".into(), "NVIDIA_only".into()));
        } else {
            // DRI_PRIME=pci-0000_79_00_0 selects the GPU for Mesa OpenGL and Vulkan
            let dri_prime = format!("pci-{}", self.pci_slot.replace([':', '.'], "_"));
            env.push(("DRI_PRIME".into(), dri_prime));
            env.push(("__GLX_VENDOR_LIBRARY_NAME".into(), "mesa".into()));
            env.push(("__VK_LAYER_NV_optimus".into(), "non_NVIDIA_only".into()));
        }
        env
    }
}

fn read_hex(path: &std::path::Path) -> Option<u16> {
    let s = fs::read_to_string(path).ok()?;
    u16::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()
}

/// Name from `lspci -mm -s <slot>`: "Vendor Device", e.g. "NVIDIA Corporation GB203 [GeForce RTX 5080]".
fn lspci_name(slot: &str) -> Option<String> {
    let out = Command::new("lspci").args(["-mm", "-s", slot]).output().ok()?;
    let line = String::from_utf8_lossy(&out.stdout);
    let fields: Vec<&str> = line.split('"').collect();
    // 0: slot, 1: class, 3: vendor, 5: device
    let vendor = fields.get(3)?.trim();
    let device = fields.get(5)?.trim();
    // Prefer the bracketed marketing name when present: "GB203 [GeForce RTX 5080]"
    let device = match (device.find('['), device.rfind(']')) {
        (Some(a), Some(b)) if b > a => &device[a + 1..b],
        _ => device,
    };
    // "Advanced Micro Devices, Inc. [AMD/ATI]" -> "AMD"; "NVIDIA Corporation" -> "NVIDIA"
    let vendor_short = match (vendor.find('['), vendor.rfind(']')) {
        (Some(a), Some(b)) if b > a => vendor[a + 1..b].split('/').next().unwrap_or(vendor),
        _ => vendor.split_whitespace().next().unwrap_or(vendor).trim_end_matches(','),
    };
    Some(format!("{vendor_short} {device}"))
}

/// Lists the GPUs that drive DRM devices (/sys/class/drm/cardN).
pub fn scan_gpus() -> Vec<Gpu> {
    let mut gpus: Vec<Gpu> = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return gpus;
    };
    let mut cards: Vec<_> = entries
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.starts_with("card") && !n.contains('-')
        })
        .collect();
    cards.sort_by_key(|e| e.file_name());

    for card in cards {
        let dev = card.path().join("device");
        let (Some(vendor), Some(device)) = (read_hex(&dev.join("vendor")), read_hex(&dev.join("device"))) else {
            continue;
        };
        let Ok(real) = fs::canonicalize(&dev) else { continue };
        let pci_slot = real
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if gpus.iter().any(|g| g.pci_slot == pci_slot) {
            continue;
        }
        let primary = fs::read_to_string(dev.join("boot_vga"))
            .map(|s| s.trim() == "1")
            .unwrap_or(false);
        let name = lspci_name(&pci_slot).unwrap_or_else(|| {
            let driver = fs::read_link(dev.join("driver"))
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                .unwrap_or_else(|| "GPU".into());
            format!("{driver} {vendor:04x}:{device:04x}")
        });
        gpus.push(Gpu {
            name,
            vendor,
            device,
            pci_slot,
            primary,
        });
    }
    gpus
}
