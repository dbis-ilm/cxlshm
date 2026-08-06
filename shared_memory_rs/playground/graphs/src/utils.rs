use crate::primitives::{UNVISITED, filter_unvisited};
use clap::Parser;
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

const CHUNK: usize = 512;

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    #[arg(short, long, default_value_t = 0)]
    pub num_hosts: usize,

    #[arg(short, long, default_value_t = 0)]
    pub threads: usize,

    #[arg(long, default_value_t = 4096)]
    pub nodes: usize,

    #[arg(long, default_value_t = 8)]
    pub degree: usize,

    #[arg(long, default_value_t = 0)]
    pub source: u64,

    #[arg(long, default_value_t = 0xC0FFEE)]
    pub seed: u64,

    /// Load the graph from a Matrix Market (.mtx) file instead of generating one
    #[arg(long)]
    pub mtx: Option<String>,
}

pub fn resolve_threads(requested: usize) -> usize {
    if requested != 0 {
        requested
    } else {
        std::thread::available_parallelism()
            .map(|p| p.get())
            .unwrap_or(1)
    }
}

pub struct Csr {
    pub row_ptr: Vec<u64>,
    pub col_idx: Vec<u64>,
}

pub fn gen_csr(nodes: usize, degree: usize, seed: u64) -> Csr {
    let mut state = seed | 1;
    let mut next_rand = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 1
    };

    let mut adj: Vec<Vec<u64>> = vec![Vec::new(); nodes];
    fn add_edge(a: usize, b: usize, adj: &mut Vec<Vec<u64>>) {
        if a != b && !adj[a].contains(&(b as u64)) {
            adj[a].push(b as u64);
            adj[b].push(a as u64);
        }
    }

    for i in 0..nodes {
        add_edge(i, (i + 1) % nodes, &mut adj);
    }
    for i in 0..nodes {
        for _ in 0..degree {
            let j = (next_rand() as usize) % nodes;
            add_edge(i, j, &mut adj);
        }
    }

    let mut row_ptr = Vec::with_capacity(nodes + 1);
    let mut col_idx = Vec::new();
    row_ptr.push(0u64);
    for i in 0..nodes {
        for nb in &adj[i] {
            col_idx.push(*nb);
        }
        row_ptr.push(col_idx.len() as u64);
    }
    Csr { row_ptr, col_idx }
}

fn parse_mtx_err(path: &str, msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{path}: {msg}"))
}

struct SendMutPtr<T>(*mut T);
unsafe impl<T> Send for SendMutPtr<T> {}
unsafe impl<T> Sync for SendMutPtr<T> {}

#[inline]
fn scan_u64(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let n = bytes.len();
    while *pos < n && !bytes[*pos].is_ascii_digit() {
        if bytes[*pos] == b'%' {
            return None;
        }
        *pos += 1;
    }
    if *pos >= n {
        return None;
    }
    let mut v = 0u64;
    while *pos < n && bytes[*pos].is_ascii_digit() {
        v = v * 10 + (bytes[*pos] - b'0') as u64;
        *pos += 1;
    }
    Some(v)
}

#[inline]
fn next_line_start(data: &[u8], mut p: usize) -> usize {
    let len = data.len();
    if p >= len {
        return len;
    }
    while p < len && data[p - 1] != b'\n' {
        p += 1;
    }
    p
}

/// Loads an undirected graph from a Matrix Market coordinate (.mtx) file
pub fn load_mtx(path: &str, threads: usize) -> io::Result<Csr> {
    let data = std::fs::read(path)?;
    let len = data.len();

    let mut pos = 0usize;
    let mut nodes = 0usize;
    let mut data_start = None;
    while pos < len {
        let line_end = match data[pos..].iter().position(|&c| c == b'\n') {
            Some(off) => pos + off,
            None => len,
        };
        let line = &data[pos..line_end];
        let trimmed = line.strip_prefix(b" ").unwrap_or(line);
        if !line.is_empty()
            && trimmed.first() != Some(&b'%')
            && line.iter().any(|c| c.is_ascii_digit())
        {
            let mut lp = 0usize;
            let rows =
                scan_u64(line, &mut lp).ok_or_else(|| parse_mtx_err(path, "bad row count"))?;
            let cols =
                scan_u64(line, &mut lp).ok_or_else(|| parse_mtx_err(path, "bad col count"))?;
            nodes = (rows.max(cols)) as usize;
            data_start = Some((line_end + 1).min(len));
            break;
        }
        pos = line_end + 1;
    }

    let data_start = data_start.ok_or_else(|| parse_mtx_err(path, "missing header line"))?;

    if nodes == 0 {
        return Ok(Csr {
            row_ptr: vec![0u64],
            col_idx: Vec::new(),
        });
    }

    let nthreads = threads.max(1);

    let mut bounds = Vec::with_capacity(nthreads + 1);
    let span = len - data_start;
    for k in 0..nthreads {
        bounds.push(next_line_start(&data, data_start + span * k / nthreads));
    }
    bounds.push(len);

    let deg: Vec<AtomicU32> = (0..nodes).map(|_| AtomicU32::new(0)).collect();
    let data_ref = &data;
    let deg_ref = &deg;
    let bounds_ref = &bounds;

    // Phase 1: parse edges and count degrees in parallel.
    let per_thread: Vec<Vec<(u32, u32)>> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(nthreads);
        for t in 0..nthreads {
            handles.push(s.spawn(move || {
                let start = bounds_ref[t];
                let end = bounds_ref[t + 1];
                let mut edges: Vec<(u32, u32)> = Vec::new();
                for line in data_ref[start..end].split(|&c| c == b'\n') {
                    let mut lp = 0usize;
                    let a = match scan_u64(line, &mut lp) {
                        Some(v) => v,
                        None => continue,
                    };
                    let b = match scan_u64(line, &mut lp) {
                        Some(v) => v,
                        None => continue,
                    };
                    if a == 0 || b == 0 || a > nodes as u64 || b > nodes as u64 || a == b {
                        continue;
                    }
                    let a = (a - 1) as u32;
                    let b = (b - 1) as u32;
                    deg_ref[a as usize].fetch_add(1, Ordering::Relaxed);
                    deg_ref[b as usize].fetch_add(1, Ordering::Relaxed);
                    edges.push((a, b));
                }
                edges
            }));
        }
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    // Prefix sum -> row_ptr, and per-node write cursors.
    let mut row_ptr = vec![0u64; nodes + 1];
    for i in 0..nodes {
        row_ptr[i + 1] = row_ptr[i] + deg[i].load(Ordering::Relaxed) as u64;
    }
    let total = row_ptr[nodes] as usize;
    let mut col_idx = vec![0u64; total];

    let cursor: Vec<AtomicU64> = (0..nodes).map(|i| AtomicU64::new(row_ptr[i])).collect();
    let cursor_ref = &cursor;
    let col_ptr = SendMutPtr(col_idx.as_mut_ptr());
    let per_thread_ref = &per_thread;

    // Phase 2: scatter both directions into col_idx (disjoint slots via atomic cursors).
    std::thread::scope(|s| {
        for t in 0..nthreads {
            let col_ptr = &col_ptr;s
            s.spawn(move || {
                for &(a, b) in &per_thread_ref[t] {
                    let pa = cursor_ref[a as usize].fetch_add(1, Ordering::Relaxed) as usize;
                    unsafe { *col_ptr.0.add(pa) = b as u64 };
                    let pb = cursor_ref[b as usize].fetch_add(1, Ordering::Relaxed) as usize;
                    unsafe { *col_ptr.0.add(pb) = a as u64 };
                }
            });
        }
    });

    Ok(Csr { row_ptr, col_idx })
}

pub fn bfs_sequential(csr: &Csr, source: u64) -> Vec<u64> {
    let nodes = csr.row_ptr.len() - 1;
    let mut dist = vec![UNVISITED; nodes];
    let mut frontier = vec![source];
    dist[source as usize] = 0;
    let mut level = 0u64;
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for node in frontier {
            let start = csr.row_ptr[node as usize] as usize;
            let end = csr.row_ptr[node as usize + 1] as usize;
            for e in start..end {
                let nb = csr.col_idx[e];
                if dist[nb as usize] == UNVISITED {
                    dist[nb as usize] = level + 1;
                    next.push(nb);
                }
            }
        }
        frontier = next;
        level += 1;
    }
    dist
}

/// Host-local parallel BFS without cxl
pub fn bfs_host_parallel(csr: &Csr, source: u64, threads: usize) -> Vec<u64> {
    let nodes = csr.row_ptr.len() - 1;
    let dist: Vec<AtomicU64> = (0..nodes).map(|_| AtomicU64::new(UNVISITED)).collect();
    dist[source as usize].store(0, Ordering::Relaxed);

    let mut cur = vec![source];
    while !cur.is_empty() {
        let cursor = AtomicUsize::new(0);
        let next: Mutex<Vec<u64>> = Mutex::new(Vec::new());
        let cur_ref = &cur;
        let dist_ref = &dist;
        let csr_ref = csr;
        let next_ref = &next;
        let cursor_ref = &cursor;

        std::thread::scope(|s| {
            for _ in 0..threads.max(1) {
                s.spawn(move || {
                    let dist_ptr = dist_ref.as_ptr() as *const u64;
                    let col_ptr = csr_ref.col_idx.as_ptr();
                    let mut local: Vec<u64> = Vec::new();
                    let mut cand: Vec<u64> = Vec::new();
                    loop {
                        let start = cursor_ref.fetch_add(CHUNK, Ordering::Relaxed);
                        if start >= cur_ref.len() {
                            break;
                        }
                        let end = (start + CHUNK).min(cur_ref.len());
                        for idx in start..end {
                            let node = cur_ref[idx] as usize;
                            let nd = dist_ref[node].load(Ordering::Relaxed) + 1;
                            let rs = csr_ref.row_ptr[node] as usize;
                            let re = csr_ref.row_ptr[node + 1] as usize;
                            cand.clear();
                            filter_unvisited(dist_ptr, unsafe { col_ptr.add(rs) }, re - rs, &mut cand);

                            // todo
                            for nb in &cand {
                                if dist_ref[*nb as usize]
                                    .compare_exchange(
                                        UNVISITED,
                                        nd,
                                        Ordering::Relaxed,
                                        Ordering::Relaxed,
                                    )
                                    .is_ok()
                                {
                                    local.push(*nb);
                                }
                            }
                        }
                    }
                    next_ref.lock().unwrap().extend(local);
                });
            }
        });

        cur = next.into_inner().unwrap();
    }

    dist.into_iter().map(|a| a.into_inner()).collect()
}
