use crate::models::{MetricsHistoryBundle, ServerMetricsEvent, ServerMetricsPoint};
use crate::state::AppState;
use chrono::Local;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind,
    System,
};
use tauri::{AppHandle, Emitter};

struct RawSample {
    pid: u32,
    cpu_percent: f32,
    ram_mb: f64,
}

struct TickOutput {
    system_free_ram_mb: f64,
    system_total_ram_mb: f64,
    samples: HashMap<String, RawSample>,
}

pub fn spawn_metrics_loop(app: AppHandle, state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        let mut sys = Some(System::new_with_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::nothing())
                .with_memory(MemoryRefreshKind::everything()),
        ));

        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        loop {
            ticker.tick().await;

            let targets: Vec<(String, u32)> = {
                let procs = state.processes.read().await;
                procs.iter().map(|(id, p)| (id.clone(), p.pid)).collect()
            };

            let mut taken_sys = match sys.take() {
                Some(s) => s,
                None => break,
            };

            let result = tokio::task::spawn_blocking(move || {
                taken_sys.refresh_memory();
                if !targets.is_empty() {
                    taken_sys.refresh_processes_specifics(
                        ProcessesToUpdate::All,
                        true,
                        ProcessRefreshKind::nothing().with_cpu().with_memory(),
                    );
                }

                let cpu_count = taken_sys.cpus().len().max(1) as f32;
                let total_ram_mb = bytes_to_mb(taken_sys.total_memory());
                let free_ram_mb = bytes_to_mb(taken_sys.available_memory());

                let mut children_map: HashMap<Pid, Vec<Pid>> = HashMap::new();
                if !targets.is_empty() {
                    for (pid, proc_info) in taken_sys.processes() {
                        if let Some(ppid) = proc_info.parent() {
                            children_map.entry(ppid).or_default().push(*pid);
                        }
                    }
                }

                let mut samples = HashMap::new();
                for (server_id, root_pid_u32) in targets {
                    let root_pid = Pid::from_u32(root_pid_u32);
                    let mut stack = vec![root_pid];
                    let mut visited = HashSet::new();
                    let mut total_cpu: f32 = 0.0;
                    let mut total_mem_bytes: u64 = 0;

                    while let Some(pid) = stack.pop() {
                        if !visited.insert(pid) {
                            continue;
                        }
                        if let Some(proc_info) = taken_sys.process(pid) {
                            total_cpu += proc_info.cpu_usage();
                            total_mem_bytes += proc_info.memory();
                        }
                        if let Some(kids) = children_map.get(&pid) {
                            stack.extend(kids.iter().copied());
                        }
                    }

                    let normalized_cpu = (total_cpu / cpu_count).clamp(0.0, 100.0);
                    samples.insert(
                        server_id,
                        RawSample {
                            pid: root_pid_u32,
                            cpu_percent: (normalized_cpu * 10.0).round() / 10.0,
                            ram_mb: (bytes_to_mb(total_mem_bytes) * 10.0).round() / 10.0,
                        },
                    );
                }

                (
                    taken_sys,
                    TickOutput {
                        system_free_ram_mb: (free_ram_mb * 10.0).round() / 10.0,
                        system_total_ram_mb: (total_ram_mb * 10.0).round() / 10.0,
                        samples,
                    },
                )
            })
            .await;

            let Ok((returned_sys, output)) = result else {
                break;
            };
            sys = Some(returned_sys);

            let now_ms = Local::now().timestamp_millis();
            let mut events_to_emit = Vec::new();

            {
                let mut runtimes = state.runtimes.write().await;
                for (server_id, sample) in output.samples {
                    let rt = runtimes.entry(server_id.clone()).or_default();
                    if rt.pid != Some(sample.pid) {
                        continue;
                    }
                    let uptime_sec = rt
                        .started_at
                        .map(|s| ((now_ms - s).max(0) / 1000) as u64)
                        .unwrap_or(0);

                    let point = ServerMetricsPoint {
                        timestamp_ms: now_ms,
                        cpu_percent: sample.cpu_percent,
                        ram_mb: sample.ram_mb,
                        uptime_sec,
                        system_free_ram_mb: output.system_free_ram_mb,
                        system_total_ram_mb: output.system_total_ram_mb,
                    };

                    if rt.metrics_history.len() >= 60 {
                        rt.metrics_history.pop_front();
                    }
                    rt.metrics_history.push_back(point.clone());
                    rt.latest_metrics = Some(point.clone());

                    events_to_emit.push(ServerMetricsEvent {
                        server_id,
                        cpu_percent: point.cpu_percent,
                        ram_mb: point.ram_mb,
                        uptime_sec: point.uptime_sec,
                        system_free_ram_mb: output.system_free_ram_mb,
                        system_total_ram_mb: output.system_total_ram_mb,
                        timestamp_ms: now_ms,
                    });
                }
            }

            for ev in events_to_emit {
                let _ = app.emit("server:metrics", &ev);
            }
        }
    });
}

pub async fn get_metrics_history(
    state: &Arc<AppState>,
    server_id: &str,
) -> Result<MetricsHistoryBundle, String> {
    let (system_free_ram_mb, system_total_ram_mb) = tokio::task::spawn_blocking(|| {
        let mut s = System::new_with_specifics(
            RefreshKind::nothing().with_memory(MemoryRefreshKind::everything()),
        );
        s.refresh_memory();
        (
            (bytes_to_mb(s.available_memory()) * 10.0).round() / 10.0,
            (bytes_to_mb(s.total_memory()) * 10.0).round() / 10.0,
        )
    })
    .await
    .map_err(|e| format!("Failed to read system memory: {e}"))?;

    let runtimes = state.runtimes.read().await;
    let points = runtimes
        .get(server_id)
        .map(|rt| rt.metrics_history.iter().cloned().collect())
        .unwrap_or_default();

    Ok(MetricsHistoryBundle {
        points,
        system_free_ram_mb,
        system_total_ram_mb,
    })
}

fn bytes_to_mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}
