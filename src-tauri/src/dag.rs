//! Shared task-dependency DAG utilities.
//!
//! Every write path that persists `task_dependencies` should go through this
//! module so the persisted graph stays transitively reduced (direct
//! predecessors only). Planner-side callers use the pure helpers; command /
//! rework paths use the `rusqlite` helpers.

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;

use crate::agent::planner::PlannerTask;

/// `task_id -> upstream task ids` (producer edges only).
pub type DependencyGraph = HashMap<String, Vec<String>>;

fn dedup_preserve_order(items: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if !out.iter().any(|existing| existing == item) {
            out.push(item.clone());
        }
    }
    out
}

/// True when `start` reaches `target` by walking upstream (`depends_on`) edges.
pub fn reaches_upstream(graph: &DependencyGraph, start: &str, target: &str) -> bool {
    if start == target {
        return false;
    }
    let mut stack: Vec<String> = graph.get(start).cloned().unwrap_or_default();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(cur) = stack.pop() {
        if cur == target {
            return true;
        }
        if !seen.insert(cur.clone()) {
            continue;
        }
        if let Some(next) = graph.get(&cur) {
            for dep in next {
                if !seen.contains(dep) {
                    stack.push(dep.clone());
                }
            }
        }
    }
    false
}

/// Remove duplicate and transitive-redundant entries from one task's
/// `depends_on` list while preserving the original order.
///
/// An entry `d` is redundant when another entry `e` of the same task already
/// reaches `d` upstream (`e` -> ... -> d). Keeping only direct predecessors
/// preserves reachability (and therefore artifact-closure checks) while
/// eliminating cross-layer shortcut edges.
pub fn reduce_dependency_list(depends_on: &[String], graph: &DependencyGraph) -> Vec<String> {
    let unique = dedup_preserve_order(depends_on);
    unique
        .iter()
        .filter(|dep| {
            !unique.iter().any(|other| {
                other.as_str() != dep.as_str()
                    && reaches_upstream(graph, other.as_str(), dep.as_str())
            })
        })
        .cloned()
        .collect()
}

/// Replace every task's `depends_on` with its transitive reduction in place.
/// Returns the number of edges removed (including duplicate entries).
pub fn reduce_transitive_dependencies(tasks: &mut [PlannerTask]) -> usize {
    let graph: DependencyGraph = tasks
        .iter()
        .map(|t| (t.id.clone(), dedup_preserve_order(&t.depends_on)))
        .collect();

    let mut removed = 0;
    for task in tasks.iter_mut() {
        let before = task.depends_on.len();
        task.depends_on = reduce_dependency_list(&task.depends_on, &graph);
        removed += before.saturating_sub(task.depends_on.len());
    }
    removed
}

/// Load a mission's producer dependency graph (`task_id -> upstream ids`).
/// Reference edges are provenance annotations and never participate in
/// transitive reduction. When `exclude_task_id` is set, that task's own edge
/// list is skipped so callers can evaluate a replacement list against the rest
/// of the graph.
pub fn load_mission_dependency_graph(
    conn: &Connection,
    mission_id: &str,
    exclude_task_id: Option<&str>,
) -> rusqlite::Result<DependencyGraph> {
    let mut map: DependencyGraph = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT id FROM tasks WHERE mission_id = ?1")?;
        let ids = stmt.query_map([mission_id], |row| row.get::<_, String>(0))?;
        for id in ids {
            let id = id?;
            if Some(id.as_str()) == exclude_task_id {
                continue;
            }
            map.insert(id, Vec::new());
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT td.task_id, td.depends_on
             FROM task_dependencies td
             JOIN tasks t ON t.id = td.task_id
             WHERE t.mission_id = ?1 AND td.kind = 'producer'",
        )?;
        let rows = stmt.query_map([mission_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (task_id, dep) = row?;
            if Some(task_id.as_str()) == exclude_task_id {
                continue;
            }
            map.entry(task_id).or_default().push(dep);
        }
    }
    Ok(map)
}

/// Prune transitive-redundant producer edges already persisted for a mission.
/// Returns the number of deleted edge rows. Idempotent.
pub fn normalize_mission_dependencies(
    conn: &Connection,
    mission_id: &str,
) -> rusqlite::Result<usize> {
    let graph = load_mission_dependency_graph(conn, mission_id, None)?;
    let mut task_ids: Vec<String> = graph.keys().cloned().collect();
    task_ids.sort();

    let mut removed = 0;
    for task_id in task_ids {
        let deps = graph.get(&task_id).cloned().unwrap_or_default();
        let reduced = reduce_dependency_list(&deps, &graph);
        let reduced_set: HashSet<&String> = reduced.iter().collect();
        for dep in &deps {
            if reduced_set.contains(dep) {
                continue;
            }
            removed += conn.execute(
                "DELETE FROM task_dependencies
                 WHERE task_id = ?1 AND depends_on = ?2 AND kind = 'producer'",
                rusqlite::params![task_id, dep],
            )?;
        }
    }
    Ok(removed)
}

/// Replace one task's persisted dependency list with its reduced producer
/// form. Returns the reduced list that was written.
pub fn replace_task_dependencies(
    conn: &Connection,
    mission_id: &str,
    task_id: &str,
    depends_on: &[String],
) -> rusqlite::Result<Vec<String>> {
    let graph = load_mission_dependency_graph(conn, mission_id, Some(task_id))?;
    let reduced = reduce_dependency_list(depends_on, &graph);

    // Only producer edges are user-owned topology. Reference edges are
    // provenance annotations and must survive a manual dependency edit.
    conn.execute(
        "DELETE FROM task_dependencies WHERE task_id = ?1 AND kind = 'producer'",
        [task_id],
    )?;
    for dep_id in &reduced {
        conn.execute(
            "INSERT INTO task_dependencies (task_id, depends_on, kind)
             VALUES (?1, ?2, 'producer')
             ON CONFLICT(task_id, depends_on) DO UPDATE SET kind = 'producer'",
            rusqlite::params![task_id, dep_id],
        )?;
    }
    Ok(reduced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrations_run_on;

    #[test]
    fn reduce_handles_chain_and_diamond() {
        let graph: DependencyGraph = HashMap::from([
            ("D".into(), vec!["B".into(), "C".into()]),
            ("B".into(), vec!["A".into()]),
            ("C".into(), vec!["A".into()]),
            ("A".into(), vec![]),
        ]);
        assert_eq!(
            reduce_dependency_list(&["A".into(), "B".into(), "C".into()], &graph),
            vec!["B".to_string(), "C".to_string()]
        );
    }

    #[test]
    fn db_helpers_normalize_and_replace() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        migrations_run_on(&conn).unwrap();
        conn.execute(
            "INSERT INTO missions (id, title, description, status)
             VALUES ('m1', 'M', 'd', 'draft')",
            [],
        )
        .unwrap();
        for id in ["A", "B", "C", "D"] {
            conn.execute(
                "INSERT INTO tasks (id, mission_id, title, description, status)
                 VALUES (?1, 'm1', ?1, 'd', 'pending')",
                [id],
            )
            .unwrap();
        }
        // Non-minimal graph: A->B->C, C depends on A redundantly, D depends on A.
        for (task, dep_on) in [
            ("B", "A"),
            ("C", "B"),
            ("C", "A"),
            ("D", "A"),
            ("D", "C"),
        ] {
            conn.execute(
                "INSERT INTO task_dependencies (task_id, depends_on) VALUES (?1, ?2)",
                [task, dep_on],
            )
            .unwrap();
        }
        // Reference edge into a shortcut should survive normalization.
        conn.execute(
            "INSERT INTO task_dependencies (task_id, depends_on, kind)
             VALUES ('D', 'B', 'reference')",
            [],
        )
        .unwrap();

        let removed = normalize_mission_dependencies(&conn, "m1").unwrap();
        // C->A and D->A are both implied by the A->B->C chain.
        assert_eq!(removed, 2);

        let mut stmt = conn
            .prepare(
                "SELECT task_id, depends_on, kind FROM task_dependencies
                 ORDER BY task_id, depends_on",
            )
            .unwrap();
        let rows: Vec<(String, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let rendered: Vec<String> = rows
            .iter()
            .map(|(t, d, k)| format!("{t}->{d}:{k}"))
            .collect();
        assert!(rendered.contains(&"C->B:producer".to_string()));
        assert!(!rendered.contains(&"C->A:producer".to_string()));
        assert!(rendered.contains(&"D->B:reference".to_string()));
        assert!(rendered.contains(&"D->C:producer".to_string()));
        assert!(!rendered.contains(&"D->A:producer".to_string()));

        // replace_task_dependencies: D now declares both C and A (A is implied
        // by C -> B -> A), so only C is persisted.
        let written = replace_task_dependencies(
            &conn,
            "m1",
            "D",
            &["A".to_string(), "C".to_string()],
        )
        .unwrap();
        assert_eq!(written, vec!["C".to_string()]);
        let deps: Vec<(String, String)> = conn
            .prepare("SELECT depends_on, kind FROM task_dependencies WHERE task_id = 'D' ORDER BY depends_on")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        // Reference provenance survives; the manually declared producer edge
        // is reduced to the direct predecessor C.
        assert_eq!(
            deps,
            vec![
                ("B".to_string(), "reference".to_string()),
                ("C".to_string(), "producer".to_string()),
            ]
        );
    }

    #[test]
    fn reduce_transitive_dependencies_dedups_and_prunes() {
        use crate::agent::planner::{NodeKind, PlannerTask};
        let make = |id: &str, deps: &[&str]| PlannerTask {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            complexity: "low".into(),
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            expected_output: None,
            role: None,
            additional_skills: vec![],
            produces_artifacts: vec![],
            consumes_artifacts: vec![],
            file_scope_hints: Default::default(),
            kind: NodeKind::Work,
            merge_parents: vec![],
        };
        let mut tasks = vec![
            make("A", &[]),
            make("B", &["A"]),
            make("C", &["A", "B", "B"]),
        ];
        let removed = reduce_transitive_dependencies(&mut tasks);
        assert_eq!(removed, 2);
        assert_eq!(tasks[2].depends_on, vec!["B".to_string()]);
    }
}
