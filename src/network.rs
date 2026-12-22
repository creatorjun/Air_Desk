//! Local address inventory. Windows may deliver several partial notifications
//! for a single interface change, so always re-read the authoritative table.

use std::collections::{BTreeSet, HashMap};
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr;
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tokio::time::{self, MissedTickBehavior};
use windows_sys::Win32::Foundation::{HANDLE, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, FreeMibTable, GetIfEntry2, GetUnicastIpAddressTable,
    IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW,
    MIB_UNICASTIPADDRESS_TABLE, NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, IpDadStatePreferred, SOCKADDR_INET,
};

// A process-wide signal avoids passing a borrowed pointer to a Windows worker
// thread. Even a late callback can safely notify after the watcher exits.
static CHANGED: Notify = Notify::const_new();

unsafe extern "system" fn address_changed(
    _: *const c_void,
    _: *const MIB_UNICASTIPADDRESS_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    CHANGED.notify_one();
}

struct Subscription(HANDLE);

// SAFETY: the opaque registration can be cancelled on any thread except the
// callback itself. The callback only signals Notify and never owns this guard.
unsafe impl Send for Subscription {}

impl Subscription {
    fn register() -> Option<Self> {
        let mut handle = ptr::null_mut();
        // SAFETY: the function and signal have static lifetime, no borrowed
        // caller context is supplied, and the output pointer is writable.
        let result = unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(address_changed),
                ptr::null(),
                false,
                &mut handle,
            )
        };
        if result == NO_ERROR {
            Some(Self(handle))
        } else {
            None
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // SAFETY: exactly one owner of a successful registration.
        unsafe { CancelMibChangeNotify2(self.0) };
    }
}

struct Table(*mut MIB_UNICASTIPADDRESS_TABLE);

impl Drop for Table {
    fn drop(&mut self) {
        // SAFETY: GetUnicastIpAddressTable owns this allocation until released.
        unsafe { FreeMibTable(self.0.cast()) };
    }
}

fn decode(addr: &SOCKADDR_INET) -> Option<IpAddr> {
    // SAFETY: the IP Helper table supplies a SOCKADDR_INET tagged by si_family.
    // IPv4's S_addr is in network order in memory, so preserve its byte order.
    let ip = unsafe {
        match addr.si_family {
            AF_INET => IpAddr::V4(Ipv4Addr::from(addr.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes())),
            AF_INET6 => IpAddr::V6(Ipv6Addr::from(addr.Ipv6.sin6_addr.u.Byte)),
            _ => return None,
        }
    };
    let ip = ip.to_canonical();
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return None;
    }
    match ip {
        IpAddr::V4(v4) if v4.is_link_local() || v4.is_broadcast() => None,
        IpAddr::V6(v6) if v6.is_unicast_link_local() => None,
        _ => Some(ip),
    }
}

fn snapshot() -> Option<Vec<String>> {
    let mut raw = ptr::null_mut();
    // SAFETY: writable output pointer, checked before accessing the allocation.
    let result = unsafe { GetUnicastIpAddressTable(AF_UNSPEC, &mut raw) };
    if result != NO_ERROR || raw.is_null() {
        return None;
    }
    let table = Table(raw);
    // SAFETY: Windows allocates NumEntries contiguous rows following the table
    // header. Table's Drop runs only after the slice has gone out of scope.
    let rows = unsafe {
        std::slice::from_raw_parts(
            ptr::addr_of!((*table.0).Table).cast::<MIB_UNICASTIPADDRESS_ROW>(),
            (*table.0).NumEntries as usize,
        )
    };
    let mut interfaces = HashMap::new();
    let mut addresses = BTreeSet::new();
    for row in rows {
        if row.DadState != IpDadStatePreferred {
            continue;
        }
        let Some(ip) = decode(&row.Address) else {
            continue;
        };
        let active = interfaces.entry(row.InterfaceIndex).or_insert_with(|| {
            let mut iface = MIB_IF_ROW2 {
                InterfaceLuid: row.InterfaceLuid,
                ..Default::default()
            };
            // SAFETY: GetIfEntry2 fills the supplied row identified by LUID.
            let result = unsafe { GetIfEntry2(&mut iface) };
            result == NO_ERROR
                && iface.OperStatus == IfOperStatusUp
                && iface.Type != IF_TYPE_SOFTWARE_LOOPBACK
        });
        if *active {
            addresses.insert(ip.to_string());
        }
    }
    Some(addresses.into_iter().collect())
}

pub async fn watch(tx: watch::Sender<Vec<String>>, mut stop: watch::Receiver<bool>) {
    let mut subscription = None;
    let mut poll = time::interval(Duration::from_secs(15));
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    while !*stop.borrow() {
        tokio::select! {
            biased;
            update = stop.changed() => {
                if update.is_err() {
                    return;
                }
                continue;
            }
            _ = tx.closed() => return,
            _ = poll.tick() => {
                // The first tick is immediate; polling also covers missed events.
                if subscription.is_none() {
                    subscription = Subscription::register();
                }
            }
            _ = CHANGED.notified() => time::sleep(Duration::from_millis(250)).await,
        }
        // Keep the last good snapshot if the IP Helper query failed.
        if let Ok(Some(addresses)) = tokio::task::spawn_blocking(snapshot).await {
            tx.send_if_modified(|current| {
                if *current == addresses {
                    return false;
                }
                *current = addresses;
                true
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Networking::WinSock::{SOCKADDR_IN, SOCKADDR_IN6};

    #[test]
    fn preserves_network_order_and_filters_local_only_addresses() {
        for (octets, expected) in [
            ([192, 168, 2, 15], Some("192.168.2.15")),
            ([100, 64, 0, 1], Some("100.64.0.1")),
            ([127, 0, 0, 1], None),
            ([169, 254, 2, 15], None),
            ([0, 0, 0, 0], None),
        ] {
            let mut addr = SOCKADDR_IN {
                sin_family: AF_INET,
                ..Default::default()
            };
            addr.sin_addr.S_un.S_addr = u32::from_ne_bytes(octets);
            let ip = decode(&SOCKADDR_INET { Ipv4: addr });
            assert_eq!(ip.map(|v| v.to_string()).as_deref(), expected);
        }
        for (text, expected) in [
            ("2001:db8::12", Some("2001:db8::12")),
            ("fd00::12", Some("fd00::12")),
            ("fe80::1", None),
            ("::1", None),
            ("::ffff:127.0.0.1", None),
            ("::", None),
        ] {
            let mut addr = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                ..Default::default()
            };
            addr.sin6_addr.u.Byte = text.parse::<Ipv6Addr>().unwrap().octets();
            let ip = decode(&SOCKADDR_INET { Ipv6: addr });
            assert_eq!(ip.map(|v| v.to_string()).as_deref(), expected);
        }
    }
}
