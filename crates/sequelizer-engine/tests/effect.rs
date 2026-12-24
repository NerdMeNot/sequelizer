//! What a change to a statement does to its plan.

use sequelizer_engine::plan::{Effect, Plain, Plan, PlanKind, Step};

fn step(depth: usize, operation: &str, cost: f64, rows: f64) -> Step {
    Step {
        depth,
        plain: Plain::default(),
        operation: operation.into(),
        target: None,
        details: Vec::new(),
        cost,
        estimated_rows: rows,
        actual: None,
        buffers: None,
    }
}

fn plan(steps: Vec<Step>, writes: bool) -> Plan {
    Plan {
        kind: PlanKind::Estimated,
        steps,
        planning_ms: None,
        execution_ms: None,
        writes,
    }
}

#[test]
fn a_read_is_compared_with_what_it_was() {
    let before = plan(vec![step(0, "Limit", 10.0, 10.0)], false);
    let after = plan(vec![step(0, "Seq Scan", 900.0, 4_000.0)], false);
    let effect = Effect::of(before.reach(), &after);
    assert_eq!(
        effect,
        Some(Effect {
            rows: 4_000.0,
            cost: 900.0,
            was: Some((10.0, 10.0)),
            writes: false,
        })
    );
    assert_eq!(effect.and_then(|e| e.costlier()), Some(90.0));
    // Cheaper, or no plan before (a statement that failed): nothing to flag.
    let cheaper = Effect::of(after.reach(), &before);
    assert_eq!(cheaper.and_then(|e| e.costlier()), None);
    let fixed = Effect::of(None, &after);
    assert_eq!(fixed.and_then(|e| e.costlier()), None);
    assert_eq!(Effect::of(None, &plan(Vec::new(), false)), None);
}

#[test]
fn a_write_counts_the_rows_it_changes() {
    let update = plan(
        vec![
            step(0, "Update", 50.0, 0.0),
            step(1, "Seq Scan", 50.0, 120.0),
        ],
        true,
    );
    let effect = Effect::of(None, &update);
    assert_eq!(effect.map(|e| (e.rows, e.writes)), Some((120.0, true)));
}
