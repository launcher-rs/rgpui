//! `GpuSelection` 建窗前选卡策略的单测（TODO S5）。
//!
//! 策略筛选是纯逻辑：只读 `GpuDeviceInfo` 的廉价字段，不碰任何平台 API，
//! 所以放在集成测试里即可覆盖，无需真机 GPU。

use rgpui::{GpuDeviceId, GpuDeviceInfo, GpuSelection, GpuVendor};
use std::sync::Arc;

fn hw(low: u32) -> GpuDeviceInfo {
    GpuDeviceInfo {
        id: GpuDeviceId::WindowsLuid { low, high: 0 },
        is_software_emulated: false,
        vendor_id: 0,
    }
}

fn sw() -> GpuDeviceInfo {
    GpuDeviceInfo {
        id: GpuDeviceId::WindowsLuid { low: 99, high: 0 },
        is_software_emulated: true,
        vendor_id: 0,
    }
}

#[test]
fn default_never_selects() {
    assert_eq!(GpuSelection::Default.select(&[hw(1)]), None);
}

#[test]
fn prefer_hardware_picks_first_non_software() {
    // 软件卡排在前面也必须跳过——这正是「按廉价字段筛」的意义。
    let chosen = GpuSelection::PreferHardware.select(&[sw(), hw(7), hw(8)]);
    assert_eq!(chosen, Some(GpuDeviceId::WindowsLuid { low: 7, high: 0 }));
}

#[test]
fn prefer_software_picks_the_software_adapter() {
    let chosen = GpuSelection::PreferSoftware.select(&[hw(1), sw()]);
    assert_eq!(chosen, Some(GpuDeviceId::WindowsLuid { low: 99, high: 0 }));
}

#[test]
fn by_id_requires_exact_identity() {
    let target = GpuDeviceId::WindowsLuid { low: 8, high: 0 };
    assert_eq!(
        GpuSelection::ById(target).select(&[hw(7), hw(8)]),
        Some(target)
    );
    assert_eq!(
        GpuSelection::ById(GpuDeviceId::WindowsLuid { low: 5, high: 0 }).select(&[hw(7), hw(8)]),
        None
    );
}

#[test]
fn predicate_can_encode_custom_rules() {
    let selection = GpuSelection::Predicate(Arc::new(
        |info| matches!(info.id, GpuDeviceId::WindowsLuid { low, .. } if low >= 8),
    ));
    assert_eq!(
        selection.select(&[hw(7), hw(9)]),
        Some(GpuDeviceId::WindowsLuid { low: 9, high: 0 })
    );
}

#[test]
fn unknown_identity_is_never_selected() {
    let unknown = GpuDeviceInfo {
        id: GpuDeviceId::Unknown,
        is_software_emulated: false,
        vendor_id: 0,
    };
    assert_eq!(GpuSelection::PreferHardware.select(&[unknown]), None);
    assert_eq!(
        GpuSelection::ById(GpuDeviceId::Unknown).select(&[unknown]),
        None
    );
}

#[test]
fn debug_does_not_leak_predicate_closure() {
    assert_eq!(
        format!("{:?}", GpuSelection::PreferHardware),
        "PreferHardware"
    );
    assert_eq!(
        format!("{:?}", GpuSelection::Predicate(Arc::new(|_| true))),
        "Predicate(..)"
    );
}

#[test]
fn vendor_maps_known_pci_ids() {
    assert_eq!(GpuVendor::from_vendor_id(0x10DE), GpuVendor::Nvidia);
    assert_eq!(GpuVendor::from_vendor_id(0x1002), GpuVendor::Amd);
    assert_eq!(GpuVendor::from_vendor_id(0x8086), GpuVendor::Intel);
    assert_eq!(GpuVendor::from_vendor_id(0x106B), GpuVendor::Apple);
    assert_eq!(GpuVendor::from_vendor_id(0x5143), GpuVendor::Qualcomm);
    assert_eq!(GpuVendor::from_vendor_id(0), GpuVendor::Unknown);
    assert_eq!(GpuVendor::from_vendor_id(0x1234), GpuVendor::Other(0x1234));
}

#[test]
fn predicate_can_select_by_vendor_for_decode() {
    // 音视频解码常见诉求：优先硬件厂商、跳过软件模拟卡。
    let mut intel = hw(1);
    intel.vendor_id = 0x8086;
    let mut nvidia = hw(2);
    nvidia.vendor_id = 0x10DE;
    let mut warp = sw();
    warp.vendor_id = 0x8086; // WARP 也报 Microsoft/Intel 类 id，但软件标记才是判据

    let prefer_nvidia = GpuSelection::Predicate(Arc::new(|info| {
        !info.is_software_emulated && info.vendor() == GpuVendor::Nvidia
    }));
    assert_eq!(
        prefer_nvidia.select(&[intel, nvidia, warp]),
        Some(GpuDeviceId::WindowsLuid { low: 2, high: 0 })
    );
}

#[test]
fn gpu_info_vendor_reflects_vendor_id() {
    let mut info = hw(1);
    assert_eq!(info.vendor(), GpuVendor::Unknown);
    info.vendor_id = 0x10DE;
    assert_eq!(info.vendor(), GpuVendor::Nvidia);
}
