//! Step 5 crate spike gate (design §7): weighted undirected, resolution,
//! seedable/deterministic, guaranteed-connected communities, under 1 s at 10k
//! nodes. Uses `rune-leiden` (pure Rust, zero deps, MIT).

use rune_leiden::Leiden;
use std::collections::VecDeque;
use std::time::Instant;

fn next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}

/// 100 communities x 100 nodes: ring + 20 chords each, plus weak bridges.
fn graph() -> (usize, Vec<(usize, usize, f64)>, usize) {
    let communities = 100usize;
    let members = 100usize;
    let n = communities * members;
    let mut edges = Vec::new();
    for c in 0..communities {
        let base = c * members;
        for i in 0..members {
            edges.push((base + i, base + (i + 1) % members, 1.0));
        }
        let mut s = 0x9e37_79b9_7f4a_7c15 ^ c as u64;
        for _ in 0..20 {
            let a = (next(&mut s) % members as u64) as usize;
            let b = (next(&mut s) % members as u64) as usize;
            if a != b {
                edges.push((base + a, base + b, 1.0));
            }
        }
    }
    for c in 0..communities {
        let a = c * members;
        let b = ((c + 1) % communities) * members;
        edges.push((a, b, 0.05));
    }
    (n, edges, communities)
}

fn connected(communities: &[usize], edges: &[(usize, usize, f64)], n: usize) -> bool {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(a, b, _) in edges {
        adj[a].push(b);
        adj[b].push(a);
    }
    let k = communities.iter().copied().max().unwrap_or(0) + 1;
    for c in 0..k {
        let members: Vec<usize> = (0..n).filter(|&i| communities[i] == c).collect();
        if members.is_empty() {
            continue;
        }
        let mut seen = vec![false; n];
        let mut queue = VecDeque::from([members[0]]);
        seen[members[0]] = true;
        let mut count = 1;
        while let Some(u) = queue.pop_front() {
            for &v in &adj[u] {
                if !seen[v] && communities[v] == c {
                    seen[v] = true;
                    count += 1;
                    queue.push_back(v);
                }
            }
        }
        if count != members.len() {
            return false;
        }
    }
    true
}

#[test]
fn spike_gates_pass_on_10k_nodes() {
    let (n, edges, true_communities) = graph();
    let leiden = Leiden::new().resolution(1.0).random_seed(42);

    let t = Instant::now();
    let a = leiden.fit(n, &edges);
    let elapsed = t.elapsed();
    let b = leiden.fit(n, &edges);

    assert_eq!(
        a.communities, b.communities,
        "same seed must give identical partitions"
    );
    assert!(a.n_communities > 1, "expected multiple communities");
    assert!(
        connected(&a.communities, &edges, n),
        "every returned community must be internally connected"
    );

    // Purity: each planted community should map to one detected community.
    let mut correct = 0usize;
    for c in 0..true_communities {
        let mut counts = std::collections::HashMap::new();
        for &label in &a.communities[c * 100..(c + 1) * 100] {
            *counts.entry(label).or_insert(0usize) += 1;
        }
        correct += counts.values().copied().max().unwrap_or(0);
    }
    let purity = correct as f64 / n as f64;
    eprintln!(
        "spike: n={n} edges={} communities={} purity={purity:.3} elapsed={:?}",
        edges.len(),
        a.n_communities,
        elapsed
    );
    assert!(purity > 0.9, "planted structure not recovered: {purity:.3}");
    // Debug builds are slower; release is the design gate. Keep a loose guard.
    assert!(
        elapsed.as_millis() < 5000,
        "too slow for 10k nodes: {elapsed:?}"
    );
}
