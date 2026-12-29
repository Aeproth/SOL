use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Instant;
use sysinfo::{ProcessesToUpdate, System};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
};
use windows::Win32::Networking::WinSock::AF_INET;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SocketOwnerEntry {
    pub pid: u32,
    pub process_name: String,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_addr: String,
    pub remote_port: u16,
    pub state: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkydiveTopologySnapshot {
    pub elapsed_ms: f64,
    pub total_tcp_sockets: usize,
    pub top_listeners: Vec<SocketOwnerEntry>,
}

fn ipv4_str(ip_be: u32) -> String {
    let b = ip_be.to_ne_bytes();
    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

/// Skydive-style Windows IP Helper API Process & Port Topology Snapshot (<2 ms, #401, #402, #692)
pub fn capture_network_topology() -> Result<SkydiveTopologySnapshot> {
    let t0 = Instant::now();
    let mut size: u32 = 0;
    unsafe {
        let _ = GetExtendedTcpTable(
            None,
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
    }
    let mut buf = vec![0u8; size.max(4096) as usize];
    let ret = unsafe {
        GetExtendedTcpTable(
            Some(buf.as_mut_ptr() as *mut _),
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if ret != 0 {
        anyhow::bail!("GetExtendedTcpTable returned error code {ret}");
    }

    let count = unsafe { (*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID)).dwNumEntries } as usize;
    let first_row = unsafe {
        &(*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID)).table as *const MIB_TCPROW_OWNER_PID
    };

    let mut sys = System::new().map_err(|e| anyhow::anyhow!("sysinfo init failed: {e}"))?;
    sys.refresh_processes(ProcessesToUpdate::All, true);
    let mut pid_names: HashMap<u32, String> = HashMap::new();
    for (pid, proc_) in sys.processes() {
        pid_names.insert(pid.as_u32(), proc_.name().to_string_lossy().to_string());
    }

    let mut listeners = Vec::new();
    for i in 0..count {
        let row = unsafe { *first_row.add(i) };
        let lport = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
        let rport = u16::from_be((row.dwRemotePort & 0xFFFF) as u16);
        // State 2 = LISTEN, State 5 = ESTABLISHED
        if row.dwState == 2 || row.dwState == 5 {
            listeners.push(SocketOwnerEntry {
                pid: row.dwOwningPid,
                process_name: pid_names
                    .get(&row.dwOwningPid)
                    .cloned()
                    .unwrap_or_else(|| format!("pid:{}", row.dwOwningPid)),
                local_addr: ipv4_str(row.dwLocalAddr),
                local_port: lport,
                remote_addr: ipv4_str(row.dwRemoteAddr),
                remote_port: rport,
                state: row.dwState,
            });
        }
    }
    listeners.truncate(30);

    Ok(SkydiveTopologySnapshot {
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        total_tcp_sockets: count,
        top_listeners: listeners,
    })
}
