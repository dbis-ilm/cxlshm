use crate::primitives::{UNVISITED, filter_unvisited};
use clap::Parser;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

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

fn csr_from_adjacency(adj: Vec<Vec<u64>>) -> Csr {
    let mut row_ptr = Vec::with_capacity(adj.len() + 1);
    let mut col_idx = Vec::new();
    row_ptr.push(0u64);
    for nbrs in &adj {
        for nb in nbrs {
            col_idx.push(*nb);
        }
        row_ptr.push(col_idx.len() as u64);
    }
    Csr { row_ptr, col_idx }
}

fn parse_mtx_err(path: &str, msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{path}: {msg}"))
}

pub fn load_mtx(path: &str) -> io::Result<Csr> {
    let reader = BufReader::new(File::open(path)?);

    let mut nodes = 0usize;
    let mut adj: Vec<Vec<u64>> = Vec::new();
    let mut header_done = false;

    for line in reader.lines() {
        let line = line?;
        let t = line.trim();
        if t.is_empty() || t.starts_with('%') {
            continue;
        }

        let mut it = t.split_whitespace();
        let first = it
            .next()
            .ok_or_else(|| parse_mtx_err(path, "empty data line"))?;

        if !header_done {
            let rows: usize = first
                .parse()
                .map_err(|_| parse_mtx_err(path, "bad row count"))?;
            let cols: usize = it
                .next()
                .ok_or_else(|| parse_mtx_err(path, "missing col count"))?
                .parse()
                .map_err(|_| parse_mtx_err(path, "bad col count"))?;
            nodes = rows.max(cols);
            adj = vec![Vec::new(); nodes];
            header_done = true;
            continue;
        }

        let r: usize = first
            .parse()
            .map_err(|_| parse_mtx_err(path, "bad row index"))?;
        let c: usize = it
            .next()
            .ok_or_else(|| parse_mtx_err(path, "missing col index"))?
            .parse()
            .map_err(|_| parse_mtx_err(path, "bad col index"))?;
        if r == 0 || c == 0 || r > nodes || c > nodes {
            return Err(parse_mtx_err(path, "index out of range"));
        }
        let a = r - 1;
        let b = c - 1;
        if a == b {
            continue;
        }
        adj[a].push(b as u64);
        adj[b].push(a as u64);
    }

    if !header_done {
        return Err(parse_mtx_err(path, "missing header line"));
    }
    Ok(csr_from_adjacency(adj))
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
