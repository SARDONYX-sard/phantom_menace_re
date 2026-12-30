//! Enumerate active IPv4 interfaces, including VPNs without DNS records.
use crate::x86::i18n::Msg;
use std::io;
use std::net::Ipv4Addr;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;
use windows_sys::Win32::NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp};
use windows_sys::Win32::Networking::WinSock::{AF_INET, IpDadStatePreferred};

use super::tr;

type Entries = Vec<(Ipv4Addr, String)>;

fn enumerate() -> io::Result<Entries> {
    let mut table = std::ptr::null_mut();
    // SAFETY: Windows initializes the out pointer on success.
    let code = unsafe { GetUnicastIpAddressTable(AF_INET, &mut table) };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    let mut entries = Vec::new();
    // SAFETY: The successful AF_INET query returns NumEntries IPv4 rows
    // in a variable-length array. All names and addresses are copied out
    // before the matching FreeMibTable call.
    unsafe {
        let rows = std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).Table).cast::<MIB_UNICASTIPADDRESS_ROW>(),
            (*table).NumEntries as usize,
        );
        for row in rows {
            let ip = Ipv4Addr::from(row.Address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes());
            if ip.is_loopback() || ip.is_unspecified() || row.DadState != IpDadStatePreferred {
                continue;
            }
            let mut interface = MIB_IF_ROW2 {
                InterfaceLuid: row.InterfaceLuid,
                ..Default::default()
            };
            if GetIfEntry2(&mut interface) != 0 || interface.OperStatus != IfOperStatusUp {
                continue;
            }
            let name = interface
                .Alias
                .split(|&c| c == 0)
                .next()
                .unwrap_or_default();
            entries.push((ip, String::from_utf16_lossy(name)));
        }
        FreeMibTable(table.cast());
    }
    entries.sort_by_key(|(ip, _)| (ip.is_link_local(), *ip));
    entries.dedup_by_key(|(ip, _)| *ip);
    Ok(entries)
}

#[derive(Default)]
pub(super) struct Candidates {
    worker: Option<JoinHandle<io::Result<Entries>>>,
    entries: Entries,
    error: Option<String>,
    copied: Option<(Ipv4Addr, Instant)>,
}

impl Candidates {
    pub fn refresh(&mut self) {
        if self.worker.is_none() {
            self.worker = Some(std::thread::spawn(enumerate));
            self.copied = None;
            self.error = None;
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            match self
                .worker
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("IP lookup failed")))
            {
                Ok(entries) => self.entries = entries,
                Err(e) => {
                    self.entries.clear();
                    self.error = Some(e.to_string());
                }
            }
        }
        ui.horizontal(|ui| {
            ui.strong(tr(Msg::RemoteAddresses));
            if self.worker.is_some() {
                ui.spinner();
            } else if ui.small_button(tr(Msg::RemoteRefresh)).clicked() {
                self.refresh();
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        } else if self.entries.is_empty() && self.worker.is_none() {
            ui.label(tr(Msg::RemoteNoAddresses));
        }
        egui::ScrollArea::vertical()
            .max_height(150.)
            .show(ui, |ui| {
                egui::Grid::new("host-ips").striped(true).show(ui, |ui| {
                    for (ip, name) in &self.entries {
                        ui.add(egui::Label::new(name).truncate())
                            .on_hover_text(name);
                        ui.monospace(ip.to_string());
                        let copied = self.copied.is_some_and(|(addr, time)| {
                            addr == *ip && time.elapsed() < Duration::from_secs(2)
                        });
                        let label = if copied {
                            tr(Msg::RemoteCopied)
                        } else {
                            tr(Msg::RemoteCopyIp)
                        };
                        if ui.small_button(label).clicked() {
                            ui.ctx().copy_text(ip.to_string());
                            self.copied = Some((*ip, Instant::now()));
                            ui.ctx().request_repaint_after(Duration::from_secs(2));
                        }
                        ui.end_row();
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_addresses_are_unique_and_non_loopback() {
        let entries = enumerate().unwrap();
        assert!(
            entries
                .iter()
                .all(|(ip, _)| !ip.is_loopback() && !ip.is_unspecified())
        );
        assert!(entries.windows(2).all(|pair| pair[0].0 != pair[1].0));
    }
}
