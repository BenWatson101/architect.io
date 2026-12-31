//! Adversarial geometry stress test suite implementing `Architect-Geometry-Stress-Tests.md`.
//!
//! Run 1: S1, S2, S3, S4, G1, G4, G6, X4
//! Run 2: G2, G3, G5, G7, G8, M1–M5
//! Run 3: S5–S7, X1–X3, X5, X6
//! Multipliers: Equivalent inputs (reindex/reverse, rotate+translate, reorder, event density) &
//!              Seeded randomized families (seeds 7, 71, 701, 7001).

use architect_core::editor::{EditorState, Tool};
use architect_core::export::{render_svg, ExportOptions};
use architect_core::geometry::{
    solve_polygon_area_lock, solve_polygon_area_lock_with_prev, AREA_EPS, MIN_POLY_AREA,
};
use architect_core::model::{
    AnnotationKind, AppSettings, Footprint, LeaderAnchorMode, LeaderAttachment, Presence,
    PresenceRole, Project, ShapeGeometry, Vec2, VertexLock, WallRef,
};

// =============================================================================
// Independent Geometry & Glue Validators (no shared solver logic)
// =============================================================================

fn pt(x: f64, y: f64) -> Vec2 {
    Vec2::new(x, y)
}

fn pts_from(pairs: &[(f64, f64)]) -> Vec<Vec2> {
    pairs.iter().map(|&(x, y)| Vec2::new(x, y)).collect()
}

fn indep_signed_area(pts: &[Vec2]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let o = pts[0];
    let mut acc = 0.0;
    for i in 1..(pts.len() - 1) {
        let ax = pts[i].x - o.x;
        let ay = pts[i].y - o.y;
        let bx = pts[i + 1].x - o.x;
        let by = pts[i + 1].y - o.y;
        acc += ax * by - ay * bx;
    }
    0.5 * acc
}

fn indep_point_seg_dist(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-18 {
        return p.dist(a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len2).clamp(0.0, 1.0);
    let q = Vec2::new(a.x + t * abx, a.y + t * aby);
    p.dist(q)
}

fn indep_segments_touch_or_cross(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> bool {
    let eps = 1e-9;
    let orient = |p: Vec2, q: Vec2, r: Vec2| (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
    if indep_point_seg_dist(a, c, d) <= eps
        || indep_point_seg_dist(b, c, d) <= eps
        || indep_point_seg_dist(c, a, b) <= eps
        || indep_point_seg_dist(d, a, b) <= eps
    {
        return true;
    }
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    ((o1 > eps && o2 < -eps) || (o1 < -eps && o2 > eps))
        && ((o3 > eps && o4 < -eps) || (o3 < -eps && o4 > eps))
}

fn indep_has_foldback(prev: Vec2, cur: Vec2, next: Vec2) -> bool {
    let ux = prev.x - cur.x;
    let uy = prev.y - cur.y;
    let vx = next.x - cur.x;
    let vy = next.y - cur.y;
    let ul = ux.hypot(uy);
    let vl = vx.hypot(vy);
    if ul <= 1e-12 || vl <= 1e-12 {
        return true;
    }
    let cross = (ux * vy - uy * vx).abs() / (ul * vl);
    let dot = (ux * vx + uy * vy) / (ul * vl);
    cross < 1e-4 && dot > 0.0
}

fn indep_check_simple(pts: &[Vec2], min_edge_len: f64) -> Result<(), String> {
    let n = pts.len();
    if n < 3 {
        return Err(format!("polygon has <3 vertices ({n})"));
    }
    for (i, p) in pts.iter().enumerate() {
        if !p.x.is_finite() || !p.y.is_finite() {
            return Err(format!("vertex {i} non-finite: {p:?}"));
        }
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let len = a.dist(b);
        if len < min_edge_len {
            return Err(format!("edge {i} too short: {len:.6} < {min_edge_len}"));
        }
        let prev = pts[(i + n - 1) % n];
        if indep_has_foldback(prev, a, b) {
            return Err(format!("180-deg foldback at vertex {i}: prev={prev:?}, cur={a:?}, next={b:?}"));
        }
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = pts[j];
            let d = pts[(j + 1) % n];
            if indep_segments_touch_or_cross(a, b, c, d) {
                return Err(format!(
                    "non-adjacent edges {i} ({a:?}->{b:?}) and {j} ({c:?}->{d:?}) touch/cross"
                ));
            }
        }
    }
    Ok(())
}

fn indep_check_polygon_solution(
    orig_pts: &[Vec2],
    proposed_pts: &[Vec2],
    cand_pts: &[Vec2],
    locks: &[VertexLock],
    fixed_mask: &[bool],
    expected_abs_area: f64,
) -> Result<(), String> {
    if cand_pts.len() != orig_pts.len() {
        return Err(format!(
            "vertex count mismatch: got {}, expected {}",
            cand_pts.len(),
            orig_pts.len()
        ));
    }
    indep_check_simple(cand_pts, 1e-3)?;
    let orig_sign = indep_signed_area(orig_pts).signum();
    let cand_signed = indep_signed_area(cand_pts);
    if cand_signed * orig_sign <= 0.0 {
        return Err(format!(
            "winding reversed: orig_sign={orig_sign}, cand_signed={cand_signed}"
        ));
    }
    let area_err = (cand_signed.abs() - expected_abs_area).abs();
    if area_err > 5.0 * AREA_EPS {
        return Err(format!(
            "area error {area_err:.6} > 5*AREA_EPS (got {:.6}, expected {:.6})",
            cand_signed.abs(),
            expected_abs_area
        ));
    }
    for i in 0..cand_pts.len() {
        if fixed_mask.get(i).copied().unwrap_or(false) {
            let err = cand_pts[i].dist(proposed_pts[i]);
            if err > 1e-6 {
                return Err(format!(
                    "driven/fixed_mask vertex {i} drifted by {err:.6}: got {:?}, expected {:?}",
                    cand_pts[i], proposed_pts[i]
                ));
            }
            continue;
        }
        let lk = locks.get(i).copied().unwrap_or(VertexLock::Unlocked);
        match lk {
            VertexLock::Fixed => {
                let err = cand_pts[i].dist(orig_pts[i]);
                if err > 1e-6 {
                    return Err(format!(
                        "Fixed vertex {i} moved by {err:.6}: got {:?}, orig {:?}",
                        cand_pts[i], orig_pts[i]
                    ));
                }
            }
            VertexLock::Unlocked => {}
            other => {
                let u = other.axis_unit().ok_or_else(|| format!("invalid axis on {i}"))?;
                let dx = cand_pts[i].x - orig_pts[i].x;
                let dy = cand_pts[i].y - orig_pts[i].y;
                let perp = (dx * u.y - dy * u.x).abs();
                if perp > 1e-5 {
                    return Err(format!(
                        "vertex {i} off axis {other:?} by {perp:.6} m: orig {:?}, got {:?}",
                        orig_pts[i], cand_pts[i]
                    ));
                }
            }
        }
    }
    Ok(())
}

fn indep_verify_all_glues(project: &Project) -> Result<(), String> {
    for g in &project.glues {
        let fp_a = project
            .footprint(&g.a.fp_id)
            .ok_or_else(|| format!("glue {} missing footprint A {}", g.id, g.a.fp_id))?;
        let fp_b = project
            .footprint(&g.b.fp_id)
            .ok_or_else(|| format!("glue {} missing footprint B {}", g.id, g.b.fp_id))?;
        let (a1, a2) = fp_a
            .geometry
            .wall_edge(g.a.edge_index)
            .ok_or_else(|| format!("glue {} invalid edge A {}:{}", g.id, fp_a.label, g.a.edge_index))?;
        let (b1, b2) = fp_b
            .geometry
            .wall_edge(g.b.edge_index)
            .ok_or_else(|| format!("glue {} invalid edge B {}:{}", g.id, fp_b.label, g.b.edge_index))?;
        let la = a1.dist(a2);
        let lb = b1.dist(b2);
        if la <= 1e-6 || lb <= 1e-6 {
            return Err(format!("glue {} degenerate edge length ({la}, {lb})", g.id));
        }
        let uax = (a2.x - a1.x) / la;
        let uay = (a2.y - a1.y) / la;
        let ubx = (b2.x - b1.x) / lb;
        let uby = (b2.y - b1.y) / lb;
        let cross = (uax * uby - uay * ubx).abs();
        let d1 = ((b1.x - a1.x) * (-uay) + (b1.y - a1.y) * uax).abs();
        let d2 = ((b2.x - a1.x) * (-uay) + (b2.y - a1.y) * uax).abs();
        if cross > 0.025 || d1 > 1e-3 || d2 > 1e-3 {
            return Err(format!(
                "glue {} ({}:e{} <-> {}:e{}) broken: cross={cross:.5}, d1={d1:.5}, d2={d2:.5}, A=({a1:?},{a2:?}), B=({b1:?},{b2:?})",
                g.id, fp_a.label, g.a.edge_index, fp_b.label, g.b.edge_index
            ));
        }
    }
    Ok(())
}

fn semantic_project_eq(a: &Project, b: &Project) -> bool {
    let mut ca = a.clone();
    let mut cb = b.clone();
    ca.created_at_ms = 0;
    ca.updated_at_ms = 0;
    cb.created_at_ms = 0;
    cb.updated_at_ms = 0;
    ca == cb
}

fn no_snap_settings() -> AppSettings {
    AppSettings {
        snap: false,
        grid: false,
        ..AppSettings::default()
    }
}

fn add_poly_room(
    proj: &mut Project,
    floor_idx: usize,
    label: &str,
    pts: Vec<Vec2>,
    area_lock: bool,
    locks: Vec<VertexLock>,
) -> (String, String) {
    let mut fp = Footprint::new(label, ShapeGeometry::Poly { pts });
    if area_lock {
        let a = fp.geometry.area();
        fp.area_lock = true;
        fp.area_target = Some(a);
    }
    let n = fp.vertex_count();
    fp.vertex_locks = locks;
    fp.vertex_locks_manual = vec![true; n];
    let fp_id = fp.id.clone();
    let pr = Presence::new(&fp_id, PresenceRole::Occupied);
    let pr_id = pr.id.clone();
    proj.footprints.push(fp);
    proj.floors[floor_idx].rooms.push(pr);
    (fp_id, pr_id)
}

#[allow(clippy::too_many_arguments)]
fn add_rect_room(
    proj: &mut Project,
    floor_idx: usize,
    label: &str,
    xmin: f64,
    ymin: f64,
    xmax: f64,
    ymax: f64,
    area_lock: bool,
) -> (String, String) {
    let mut fp = Footprint::new(
        label,
        ShapeGeometry::Rect {
            x: xmin,
            y: ymin,
            w: xmax - xmin,
            h: ymax - ymin,
            rotation: 0.0,
        },
    );
    if area_lock {
        let a = fp.geometry.area();
        fp.area_lock = true;
        fp.area_target = Some(a);
    }
    let fp_id = fp.id.clone();
    let pr = Presence::new(&fp_id, PresenceRole::Occupied);
    let pr_id = pr.id.clone();
    proj.footprints.push(fp);
    proj.floors[floor_idx].rooms.push(pr);
    (fp_id, pr_id)
}

/// Find the edge index on a polygon matching directed or undirected segment `(u, v)`.
fn find_edge(pts: &[Vec2], u: Vec2, v: Vec2) -> usize {
    let n = pts.len();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        if (a.dist(u) < 1e-6 && b.dist(v) < 1e-6) || (a.dist(v) < 1e-6 && b.dist(u) < 1e-6) {
            return i;
        }
    }
    panic!("edge ({u:?}, {v:?}) not found in {pts:?}");
}

// =============================================================================
// RUN 1: S1, S2, S3, S4, G1, G4, G6, X4
// =============================================================================

#[test]
fn stress_run1_s1_three_compensating_vertices() {
    let orig = pts_from(&[
        (0.0, 0.0),
        (6.0, 0.0),
        (6.0, 2.0),
        (5.0, 4.0), // tip 3 (idx 3) - AxisY
        (4.0, 2.0),
        (3.0, 4.0), // tip 2 (idx 5) - AxisY
        (2.0, 2.0),
        (1.0, 1.0), // tip 1 (idx 7) - AxisY
        (0.0, 2.0),
    ]);
    assert!((indep_signed_area(&orig).abs() - 15.0).abs() < 1e-9);
    let locks = vec![
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Fixed,
    ];

    // Direct solver: 15.0 -> 6.75 m² (feasible witness: heights (0.25, 0.25, 0.25))
    let sol = solve_polygon_area_lock(&orig, &orig, &[false; 9], &locks, 6.75, MIN_POLY_AREA);
    println!("S1 direct 6.75 m²: exact={}, stage={:?}, err={:?}", sol.exact, sol.stage, sol.failure_reason);
    if sol.exact {
        println!(
            "  S1 tips y: left={}, mid={}, right={}",
            sol.pts[7].y, sol.pts[5].y, sol.pts[3].y
        );
    }
    assert!(
        sol.exact,
        "S1 DEFECT: direct solver failed feasible 6.75 m² target requiring 3 compensating vertices: {:?}",
        sol.failure_reason
    );
    indep_check_polygon_solution(&orig, &orig, &sol.pts, &locks, &[false; 9], 6.75).unwrap();
    // All 3 tips must have moved from original heights (1, 4, 4)
    assert!((sol.pts[7].y - 1.0).abs() > 1e-4, "S1 shortest tip must move");
    assert!((sol.pts[5].y - 4.0).abs() > 1e-4, "S1 middle tip must move");
    assert!((sol.pts[3].y - 4.0).abs() > 1e-4, "S1 right tip must move");

    // Editor numeric Apply path
    let mut proj = Project::new_empty("S1");
    let (fp_id, _) = add_poly_room(&mut proj, 0, "S1Room", orig.clone(), true, locks.clone());
    let mut ed = EditorState::open(proj);
    let before = ed.project.clone();

    // Negative control: 6.0 m² is strictly impossible (requires sum of positive heights = 0)
    let neg = ed.set_area_target(&fp_id, 6.0);
    assert!(neg.is_err(), "S1 negative control 6.0 m² must be rejected");
    assert!(
        semantic_project_eq(&ed.project, &before),
        "S1 rejected 6.0 m² must leave project unchanged"
    );

    // Feasible 6.75 m² via EditorState::set_area_target
    ed.set_area_target(&fp_id, 6.75)
        .expect("S1 DEFECT: EditorState::set_area_target(6.75) failed");
    let cur = match &ed.project.footprint(&fp_id).unwrap().geometry {
        ShapeGeometry::Poly { pts } => pts.clone(),
        _ => unreachable!(),
    };
    indep_check_polygon_solution(&orig, &orig, &cur, &locks, &[false; 9], 6.75).unwrap();
}

#[test]
fn stress_run1_s2_three_vertex_bottleneck_fast_drag() {
    let orig = pts_from(&[
        (0.0, 0.0),
        (8.0, 0.0),
        (8.0, 6.0), // C (idx 2, dragged to (8 + 2.75s, 6))
        (6.0, 6.0),
        (6.0, 2.0),
        (5.0, 4.0), // tip 3 (idx 5) - AxisY
        (4.0, 2.0),
        (3.0, 4.0), // tip 2 (idx 7) - AxisY
        (2.0, 2.0),
        (1.0, 1.0), // tip 1 (idx 9) - AxisY
        (0.0, 2.0),
    ]);
    assert!((indep_signed_area(&orig).abs() - 27.0).abs() < 1e-9);
    let locks = vec![
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::Unlocked,
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Fixed,
    ];
    let mut fm = [false; 11];
    fm[2] = true;

    // 1. One jump directly to (10.75, 6) WITHOUT prev hint
    let mut prop_end = orig.clone();
    prop_end[2] = pt(10.75, 6.0);
    let jump_no_hint = solve_polygon_area_lock(&orig, &prop_end, &fm, &locks, 27.0, MIN_POLY_AREA);
    println!(
        "S2 1-jump (no hint) to (10.75,6): exact={}, stage={:?}, err={:?}",
        jump_no_hint.exact, jump_no_hint.stage, jump_no_hint.failure_reason
    );
    assert!(
        jump_no_hint.exact,
        "S2 DEFECT: 1-jump (no hint) to (10.75,6) failed: {:?}",
        jump_no_hint.failure_reason
    );
    indep_check_polygon_solution(&orig, &prop_end, &jump_no_hint.pts, &locks, &fm, 27.0).unwrap();

    // 2. 11 steps, 1100 steps, and reverse sweep (both with and without prev hint)
    for (steps, use_hint) in [(11usize, false), (11, true), (1100, false), (1100, true)] {
        let mut prev = orig.clone();
        for k in 0..=steps {
            let s = (k as f64) / (steps as f64);
            let mut prop = orig.clone();
            prop[2] = pt(8.0 + 2.75 * s, 6.0);
            let res = solve_polygon_area_lock_with_prev(
                &orig,
                &prop,
                use_hint.then_some(prev.as_slice()),
                &fm,
                &locks,
                27.0,
                MIN_POLY_AREA,
            );
            assert!(
                res.exact,
                "S2 DEFECT: steps={steps} use_hint={use_hint} failed at k={k} (Cx={:.4}): {:?}",
                prop[2].x, res.failure_reason
            );
            indep_check_polygon_solution(&orig, &prop, &res.pts, &locks, &fm, 27.0).unwrap();
            prev = res.pts;
        }
        // Reverse sweep from 1 -> 0
        for k in (0..steps).rev() {
            let s = (k as f64) / (steps as f64);
            let mut prop = orig.clone();
            prop[2] = pt(8.0 + 2.75 * s, 6.0);
            let res = solve_polygon_area_lock_with_prev(
                &orig,
                &prop,
                use_hint.then_some(prev.as_slice()),
                &fm,
                &locks,
                27.0,
                MIN_POLY_AREA,
            );
            assert!(
                res.exact,
                "S2 DEFECT: reverse steps={steps} use_hint={use_hint} failed at k={k}: {:?}",
                res.failure_reason
            );
            indep_check_polygon_solution(&orig, &prop, &res.pts, &locks, &fm, 27.0).unwrap();
            prev = res.pts;
        }
    }

    // 3. Recovery in EditorState: push to infeasible (11,6), hold last valid, resume at (10.5,6), release vs Esc!
    let mut proj = Project::new_empty("S2Editor");
    let (fp_id, pr_id) = add_poly_room(&mut proj, 0, "S2Room", orig.clone(), true, locks.clone());
    let mut ed = EditorState::open(proj);
    ed.viewport_mut().zoom = 100.0;
    ed.select_presence(&pr_id, false);
    ed.enter_poly_vertex_edit(&fp_id);
    let settings = no_snap_settings();
    let vp = ed.viewport();
    let (sx0, sy0) = vp.w2s(orig[2]);

    ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
    let (sx_ok, sy_ok) = vp.w2s(pt(10.75, 6.0));
    ed.pointer_move(f64::from(sx_ok), f64::from(sy_ok), &settings);
    let valid_at_1075 = ed.project.footprint(&fp_id).unwrap().geometry.clone();

    let (sx_bad, sy_bad) = vp.w2s(pt(11.0, 6.0));
    ed.pointer_move(f64::from(sx_bad), f64::from(sy_bad), &settings);
    assert_eq!(
        ed.project.footprint(&fp_id).unwrap().geometry,
        valid_at_1075,
        "S2 rejected (11,6) must hold last accepted preview"
    );

    let (sx_rec, sy_rec) = vp.w2s(pt(10.5, 6.0));
    ed.pointer_move(f64::from(sx_rec), f64::from(sy_rec), &settings);
    let rec_pts = match &ed.project.footprint(&fp_id).unwrap().geometry {
        ShapeGeometry::Poly { pts } => pts.clone(),
        _ => unreachable!(),
    };
    assert!((rec_pts[2].x - 10.5).abs() < 0.02, "S2 recovery to (10.5,6) failed: got {:?}", rec_pts[2]);
    ed.pointer_up();
    assert_eq!(ed.history.undo_len(), 1);

    // Esc cancel test
    ed.undo();
    ed.enter_poly_vertex_edit(&fp_id);
    ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
    ed.pointer_move(f64::from(sx_ok), f64::from(sy_ok), &settings);
    ed.pointer_move(f64::from(sx_bad), f64::from(sy_bad), &settings);
    ed.cancel_gesture();
    assert_eq!(ed.history.undo_len(), 0);
    assert_eq!(
        ed.project.footprint(&fp_id).unwrap().geometry,
        ShapeGeometry::Poly { pts: orig }
    );
}

#[test]
fn stress_run1_s3_solution_between_search_angles() {
    let orig = pts_from(&[
        (0.0, 0.0),
        (4.0, 0.0),
        (4.0, 2.0),
        (3.0, 4.0), // tip 2 (idx 3) - AxisY
        (2.0, 2.0),
        (1.0, 1.0), // tip 1 (idx 5) - AxisY
        (0.0, 2.0),
    ]);
    assert!((indep_signed_area(&orig).abs() - 9.0).abs() < 1e-9);
    let locks = vec![
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Fixed,
    ];

    for reversed in [false, true] {
        let mut pts = orig.clone();
        let mut lks = locks.clone();
        if reversed {
            pts.reverse();
            lks.reverse();
        }
        let sol = solve_polygon_area_lock(&pts, &pts, &[false; 7], &lks, 4.10, MIN_POLY_AREA);
        println!(
            "S3 (reversed={reversed}) target 4.10 m²: exact={}, stage={:?}, err={:?}",
            sol.exact, sol.stage, sol.failure_reason
        );
        assert!(
            sol.exact,
            "S3 DEFECT (reversed={reversed}): missed feasible 4.10 m² between discrete search angles: {:?}",
            sol.failure_reason
        );
        indep_check_polygon_solution(&pts, &pts, &sol.pts, &lks, &[false; 7], 4.10).unwrap();

        // Negative control: 4.00 m² must fail
        let neg = solve_polygon_area_lock(&pts, &pts, &[false; 7], &lks, 4.00, MIN_POLY_AREA);
        assert!(
            !neg.exact,
            "S3 negative control (reversed={reversed}) 4.00 m² must fail"
        );
    }
}

#[test]
fn stress_run1_s4_relaxing_axis_to_unlocked_must_not_fail() {
    let orig = pts_from(&[
        (0.0, 0.0), // A
        (8.0, 0.0), // B
        (8.0, 2.0), // C
        (6.0, 1.0), // D (idx 3)
        (0.0, 6.0), // E
    ]);
    assert!((indep_signed_area(&orig).abs() - 24.0).abs() < 1e-9);

    let make_locks = |d_lock: VertexLock| {
        vec![
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Fixed,
            d_lock,
            VertexLock::Fixed,
        ]
    };

    // 1. AxisX -> unique D = (3, 1)
    let lx = make_locks(VertexLock::AxisX);
    let sx = solve_polygon_area_lock(&orig, &orig, &[false; 5], &lx, 18.0, MIN_POLY_AREA);
    println!("S4 AxisX: exact={}, D={:?}", sx.exact, sx.pts[3]);
    assert!(sx.exact, "S4 AxisX must succeed");
    assert!(sx.pts[3].dist(pt(3.0, 1.0)) < 1e-6);
    indep_check_polygon_solution(&orig, &orig, &sx.pts, &lx, &[false; 5], 18.0).unwrap();

    // 2. AxisY -> D = (6, -0.5) crosses base -> must reject
    let ly = make_locks(VertexLock::AxisY);
    let sy = solve_polygon_area_lock(&orig, &orig, &[false; 5], &ly, 18.0, MIN_POLY_AREA);
    println!("S4 AxisY: exact={}, err={:?}", sy.exact, sy.failure_reason);
    assert!(!sy.exact, "S4 AxisY must reject crossing solution");

    // 3. Manually Unlocked -> MUST succeed (superset of AxisX; both (3,1) and (4,0.5) work)
    let lu = make_locks(VertexLock::Unlocked);
    let su = solve_polygon_area_lock(&orig, &orig, &[false; 5], &lu, 18.0, MIN_POLY_AREA);
    println!("S4 Unlocked: exact={}, stage={:?}, D={:?}, err={:?}", su.exact, su.stage, su.pts[3], su.failure_reason);
    assert!(
        su.exact,
        "S4 DEFECT: relaxing D from AxisX to Unlocked caused feasible 18 m² solve to fail: {:?}",
        su.failure_reason
    );
    indep_check_polygon_solution(&orig, &orig, &su.pts, &lu, &[false; 5], 18.0).unwrap();
}

#[test]
fn stress_run1_g1_opposite_facing_seams_cancel_area_change() {
    let z_pts = pts_from(&[
        (0.0, 0.0), // A (0)
        (4.0, 0.0), // B (1) - AxisX
        (4.0, 2.0), // C (2) - AxisX
        (8.0, 2.0), // D (3)
        (8.0, 6.0), // E (4)
        (4.0, 6.0), // F (5) - AxisX
        (4.0, 4.0), // G (6) - AxisX
        (0.0, 4.0), // H (7)
    ]);
    assert!((indep_signed_area(&z_pts).abs() - 32.0).abs() < 1e-9);
    let z_locks = vec![
        VertexLock::Fixed,
        VertexLock::AxisX,
        VertexLock::AxisX,
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::AxisX,
        VertexLock::AxisX,
        VertexLock::Fixed,
    ];

    let build_scene = |with_sep_glue: bool| {
        let mut proj = Project::new_empty("G1");
        let (z_id, _) = add_poly_room(&mut proj, 0, "ZPoly", z_pts.clone(), true, z_locks.clone());
        let (r_id, _) = add_rect_room(&mut proj, 0, "R", 4.0, 0.0, 7.0, 2.0, false);
        let (l_id, _) = add_rect_room(&mut proj, 0, "L", 1.0, 4.0, 4.0, 6.0, false);
        let mut ed = EditorState::open(proj);
        // BC = edge 1 on Z, R's left edge = edge 3 (West)
        ed.glue_walls(
            WallRef { fp_id: z_id.clone(), edge_index: 1 },
            WallRef { fp_id: r_id.clone(), edge_index: 3 },
        )
        .unwrap();
        // FG = edge 5 on Z, L's right edge = edge 1 (East)
        ed.glue_walls(
            WallRef { fp_id: z_id.clone(), edge_index: 5 },
            WallRef { fp_id: l_id.clone(), edge_index: 1 },
        )
        .unwrap();
        if with_sep_glue {
            ed.glue_walls(
                WallRef { fp_id: r_id.clone(), edge_index: 3 },
                WallRef { fp_id: l_id.clone(), edge_index: 1 },
            )
            .unwrap();
        }
        ed.viewport_mut().zoom = 100.0;
        (ed, z_id, r_id, l_id)
    };

    let settings = no_snap_settings();
    // Start from each of the 3 links: BC seam (4,1), FG seam (4,5), separated seam (4,3)
    for (link_name, seam_pt) in [
        ("BC-R", pt(4.0, 1.0)),
        ("FG-L", pt(4.0, 5.0)),
        ("R-L sep", pt(4.0, 3.0)),
    ] {
        let (mut ed, z_id, r_id, l_id) = build_scene(true);
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(seam_pt);
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);

        for target_x in [5.0, 3.0] {
            let (sx, sy) = vp.w2s(pt(target_x, seam_pt.y));
            ed.pointer_move(f64::from(sx), f64::from(sy), &settings);
            println!(
                "G1 link={link_name} target_x={target_x}: warning={:?}",
                ed.glue_drag_warning
            );
            assert!(
                ed.glue_drag_warning.is_none(),
                "G1 DEFECT: link={link_name} target_x={target_x} warned: {:?}",
                ed.glue_drag_warning
            );
            let cur = match &ed.project.footprint(&z_id).unwrap().geometry {
                ShapeGeometry::Poly { pts } => pts.clone(),
                _ => unreachable!(),
            };
            for &vi in &[1usize, 2, 5, 6] {
                assert!(
                    (cur[vi].x - target_x).abs() < 0.02,
                    "G1 link={link_name}: v{vi}.x expected {target_x}, got {:?}",
                    cur[vi]
                );
            }
            assert!((indep_signed_area(&cur).abs() - 32.0).abs() <= 5.0 * AREA_EPS);
            indep_verify_all_glues(&ed.project).unwrap();
            let _ = (&r_id, &l_id);
        }
        ed.pointer_up();
    }

    // Negative control: remove separated link and drive BC alone with FG fixed -> MUST block!
    let (mut ed, z_id, _, _) = build_scene(false);
    ed.set_vertex_lock(&z_id, 5, VertexLock::Fixed);
    ed.set_vertex_lock(&z_id, 6, VertexLock::Fixed);
    let vp = ed.viewport();
    let before = ed.project.clone();
    let (sx0, sy0) = vp.w2s(pt(4.0, 1.0));
    let (sx1, sy1) = vp.w2s(pt(5.0, 1.0));
    ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
    ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
    assert!(
        ed.glue_drag_warning.is_some(),
        "G1 control: driving BC alone with FG Fixed must be blocked"
    );
    ed.pointer_up();
    assert!(semantic_project_eq(&ed.project, &before));
}

#[test]
fn stress_run1_g4_two_individually_impossible_walls_make_legal_corner_drag() {
    let poly_pts = pts_from(&[
        (0.0, 3.0), // A (0) - AxisY
        (4.0, 3.0), // B (1) - Unlocked
        (4.0, 0.0), // C (2) - AxisX
        (8.0, 0.0), // D (3) - Fixed
        (8.0, 6.0), // E (4) - Fixed
        (0.0, 6.0), // F (5) - Fixed
    ]);
    assert!((indep_signed_area(&poly_pts).abs() - 36.0).abs() < 1e-9);
    let poly_locks = vec![
        VertexLock::AxisY,
        VertexLock::Unlocked,
        VertexLock::AxisX,
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::Fixed,
    ];

    let mut proj = Project::new_empty("G4");
    let (p_id, _) = add_poly_room(&mut proj, 0, "NotchPoly", poly_pts.clone(), true, poly_locks);
    let (r_id, pr_r_id) = add_rect_room(&mut proj, 0, "NotchRect", 0.0, 0.0, 4.0, 3.0, false);
    // Strict stationary outside supports on x=0 (FA = edge 5) and y=0 (CD = edge 2)
    let (sup_x_id, _) = add_rect_room(&mut proj, 0, "SupX", -1.0, 4.5, 0.0, 5.5, false);
    let (sup_y_id, _) = add_rect_room(&mut proj, 0, "SupY", 6.5, -1.0, 7.5, 0.0, false);

    let mut ed = EditorState::open(proj);
    // R South (edge 2, y=3) <-> Poly AB (edge 0)
    ed.glue_walls(
        WallRef { fp_id: r_id.clone(), edge_index: 2 },
        WallRef { fp_id: p_id.clone(), edge_index: 0 },
    )
    .unwrap();
    // R East (edge 1, x=4) <-> Poly BC (edge 1)
    ed.glue_walls(
        WallRef { fp_id: r_id.clone(), edge_index: 1 },
        WallRef { fp_id: p_id.clone(), edge_index: 1 },
    )
    .unwrap();
    // Stationary supports
    ed.glue_walls(
        WallRef { fp_id: p_id.clone(), edge_index: 5 },
        WallRef { fp_id: sup_x_id, edge_index: 1 },
    )
    .unwrap();
    ed.glue_walls(
        WallRef { fp_id: p_id.clone(), edge_index: 2 },
        WallRef { fp_id: sup_y_id, edge_index: 2 },
    )
    .unwrap();

    ed.viewport_mut().zoom = 100.0;
    ed.select_presence(&pr_r_id, false);
    let settings = no_snap_settings();
    let vp = ed.viewport();

    // Drag R's SE corner from (4,3) to (6,2)
    let (sx0, sy0) = vp.w2s(pt(4.0, 3.0));
    let (sx1, sy1) = vp.w2s(pt(6.0, 2.0));
    ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
    ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
    println!(
        "G4 corner (4,3)->(6,2): warning={:?}, poly={:?}, rect={:?}",
        ed.glue_drag_warning,
        ed.project.footprint(&p_id).unwrap().geometry,
        ed.project.footprint(&r_id).unwrap().geometry
    );
    assert!(
        ed.glue_drag_warning.is_none(),
        "G4 DEFECT: simultaneous legal corner drag (4,3)->(6,2) rejected: {:?}",
        ed.glue_drag_warning
    );
    let cur = match &ed.project.footprint(&p_id).unwrap().geometry {
        ShapeGeometry::Poly { pts } => pts.clone(),
        _ => unreachable!(),
    };
    assert!(cur[0].dist(pt(0.0, 2.0)) < 0.02, "G4 expected A=(0,2), got {:?}", cur[0]);
    assert!(cur[1].dist(pt(6.0, 2.0)) < 0.02, "G4 expected B=(6,2), got {:?}", cur[1]);
    assert!(cur[2].dist(pt(6.0, 0.0)) < 0.02, "G4 expected C=(6,0), got {:?}", cur[2]);
    assert!((indep_signed_area(&cur).abs() - 36.0).abs() <= 5.0 * AREA_EPS);
    indep_verify_all_glues(&ed.project).unwrap();
    ed.pointer_up();
}

#[test]
fn stress_run1_g6_hidden_upstairs_partner_rejects_atomically() {
    for hidden_first in [true, false] {
        let mut proj = Project::new_empty("G6");
        let f1_id = proj.floors[0].id.clone();
        let (drv_id, pr_drv_f1) = add_rect_room(&mut proj, 0, "Driver", -2.0, 0.0, 0.0, 9.0, false);
        let (p1_id, _) = add_rect_room(&mut proj, 0, "F1PartnerA", 0.0, 0.0, 4.0, 3.0, false);
        let (p2_id, _) = add_rect_room(&mut proj, 0, "F1PartnerB", 0.0, 3.0, 4.0, 6.0, false);

        let mut ed = EditorState::open(proj);
        ed.add_floor();
        let f2_id = ed.active_floor_id.clone();
        ed.switch_floor(&f1_id);
        ed.show_on_other_floors(&drv_id, &[(f2_id.clone(), PresenceRole::Occupied)]);

        // Floor 2 locked 12 m² partner [0,4]x[6,9] + top/bottom supports
        ed.switch_floor(&f2_id);
        let (p3_id, _) = add_rect_room(&mut ed.project, 1, "F2LockedPartner", 0.0, 6.0, 4.0, 9.0, true);
        let (sup_top_id, _) = add_rect_room(&mut ed.project, 1, "SupTop", 1.5, 5.0, 3.5, 6.0, false);
        let (sup_bot_id, _) = add_rect_room(&mut ed.project, 1, "SupBot", 1.5, 9.0, 3.5, 10.0, false);

        let glue_hidden = |ed: &mut EditorState| {
            ed.switch_floor(&f2_id);
            ed.glue_walls(
                WallRef { fp_id: drv_id.clone(), edge_index: 1 },
                WallRef { fp_id: p3_id.clone(), edge_index: 3 },
            )
            .unwrap();
            ed.glue_walls(
                WallRef { fp_id: p3_id.clone(), edge_index: 0 },
                WallRef { fp_id: sup_top_id.clone(), edge_index: 2 },
            )
            .unwrap();
            ed.glue_walls(
                WallRef { fp_id: p3_id.clone(), edge_index: 2 },
                WallRef { fp_id: sup_bot_id.clone(), edge_index: 0 },
            )
            .unwrap();
        };
        let glue_f1 = |ed: &mut EditorState| {
            ed.switch_floor(&f1_id);
            ed.glue_walls(
                WallRef { fp_id: drv_id.clone(), edge_index: 1 },
                WallRef { fp_id: p1_id.clone(), edge_index: 3 },
            )
            .unwrap();
            ed.glue_walls(
                WallRef { fp_id: drv_id.clone(), edge_index: 1 },
                WallRef { fp_id: p2_id.clone(), edge_index: 3 },
            )
            .unwrap();
        };
        if hidden_first {
            glue_hidden(&mut ed);
            glue_f1(&mut ed);
        } else {
            glue_f1(&mut ed);
            glue_hidden(&mut ed);
        }

        // From floor 1, drag Driver's East side handle (x=0, y=4.5) to x=1 -> must reject atomically!
        ed.switch_floor(&f1_id);
        ed.viewport_mut().zoom = 100.0;
        ed.history.clear();
        let before_blocked = ed.project.clone();
        ed.select_presence(&pr_drv_f1, false);
        let settings = no_snap_settings();
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(pt(0.0, 4.5));
        let (sx1, sy1) = vp.w2s(pt(1.0, 4.5));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        println!(
            "G6 (hidden_first={hidden_first}) blocked push: warning={:?}",
            ed.glue_drag_warning
        );
        assert!(
            ed.glue_drag_warning.is_some(),
            "G6 DEFECT (hidden_first={hidden_first}): upstairs locked pinned partner failed to block push!"
        );
        assert!(
            ed.glue_drag_warning.as_deref().unwrap().contains("F2LockedPartner"),
            "G6 warning should identify blocking room, got {:?}",
            ed.glue_drag_warning
        );
        assert!(
            semantic_project_eq(&ed.project, &before_blocked),
            "G6 DEFECT: rejected push mutated project state!"
        );
        ed.pointer_up();
        assert_eq!(ed.history.undo_len(), 0, "G6 fully blocked gesture must add 0 undo entries");
        assert!(semantic_project_eq(&ed.project, &before_blocked));

        // Remove ONLY the y=9 link (p3 edge 2 <-> sup_bot edge 0) and retry from Floor 1!
        let bot_glue_id = ed
            .project
            .glues
            .iter()
            .find(|g| {
                (g.a.fp_id == p3_id && g.a.edge_index == 2)
                    || (g.b.fp_id == p3_id && g.b.edge_index == 2)
            })
            .unwrap()
            .id
            .clone();
        ed.unglue(&bot_glue_id);
        assert_eq!(ed.history.undo_len(), 1);

        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        println!(
            "G6 (hidden_first={hidden_first}) after unglue y=9: warning={:?}, F2Partner={:?}",
            ed.glue_drag_warning,
            ed.project.footprint(&p3_id).unwrap().geometry
        );
        assert!(
            ed.glue_drag_warning.is_none(),
            "G6 DEFECT (hidden_first={hidden_first}): after freeing y=9 link, push should succeed, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        assert_eq!(ed.history.undo_len(), 2);

        // Verify all 3 partners reached x=1 and F2LockedPartner extended to y=10 (width=3, height=4)
        for pid in [&p1_id, &p2_id, &p3_id] {
            let bb = ed.project.footprint(pid).unwrap().geometry.bbox();
            assert!((bb.x - 1.0).abs() < 0.02, "G6 partner {pid} x expected 1.0, got {}", bb.x);
        }
        let f2_bb = ed.project.footprint(&p3_id).unwrap().geometry.bbox();
        assert!((f2_bb.y - 6.0).abs() < 0.02 && ((f2_bb.y + f2_bb.h) - 10.0).abs() < 0.02, "G6 F2LockedPartner expected y=6..10, got {f2_bb:?}");
        indep_verify_all_glues(&ed.project).unwrap();

        // One Undo restores both floors while keeping the unglue intact
        ed.undo();
        assert_eq!(ed.project.glues.iter().filter(|g| g.id == bot_glue_id).count(), 0);
        let f2_after_undo = ed.project.footprint(&p3_id).unwrap().geometry.bbox();
        assert!((f2_after_undo.x - 0.0).abs() < 1e-6 && (f2_after_undo.h - 3.0).abs() < 1e-6);
    }
}

#[test]
fn stress_run1_x4_delete_vertex_zero_solve_area_and_remap_other_floor_leaders() {
    let orig = pts_from(&[
        (2.0, -1.0), // A (0) - to delete
        (6.0, 0.0),  // B (1) - Fixed
        (6.0, 4.0),  // C (2) - AxisY (manual)
        (0.0, 4.0),  // D (3) - Fixed
        (0.0, 0.0),  // E (4) - Fixed
    ]);
    assert!((indep_signed_area(&orig).abs() - 27.0).abs() < 1e-9);
    let locks = vec![
        VertexLock::Unlocked,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Fixed,
        VertexLock::Fixed,
    ];

    let build_scene = |c_lock: VertexLock| {
        let mut proj = Project::new_empty("X4");
        let f1_id = proj.floors[0].id.clone();
        let mut lks = locks.clone();
        lks[2] = c_lock;
        let (p_id, _) = add_poly_room(&mut proj, 0, "X4Poly", orig.clone(), true, lks);
        let (partner_id, _) = add_rect_room(&mut proj, 0, "Partner", 6.0, 1.0, 8.0, 3.0, false);

        let mut ed = EditorState::open(proj);
        ed.add_floor();
        let f2_id = ed.active_floor_id.clone();
        ed.switch_floor(&f1_id);
        ed.show_on_other_floors(&p_id, &[(f2_id.clone(), PresenceRole::Occupied)]);
        // Glue BC (edge 1) to partner West (edge 3)
        ed.glue_walls(
            WallRef { fp_id: p_id.clone(), edge_index: 1 },
            WallRef { fp_id: partner_id.clone(), edge_index: 3 },
        )
        .unwrap();
        // Ensure C lock remains manual after gluing
        ed.set_vertex_lock(&p_id, 2, c_lock);

        // On Floor 2, attach 3 text leaders to A (v0), C (v2), and midpoint of CD (edge 2, t=0.5)
        ed.switch_floor(&f2_id);
        let add_attached = |ed: &mut EditorState, label: &str, mode: LeaderAnchorMode| -> String {
            let id = ed.add_text_annotation(pt(10.0, 10.0), label).unwrap();
            ed.set_text_leader(&id, true);
            let att = LeaderAttachment {
                fp_id: p_id.clone(),
                mode,
            };
            let tip = att.resolve(&ed.project, &f2_id).unwrap();
            if let Some(an) = ed
                .project
                .floor_mut(&f2_id)
                .unwrap()
                .annotations
                .iter_mut()
                .find(|a| a.id == id)
                && let AnnotationKind::Text {
                    leader_attach,
                    leader_tip,
                    ..
                } = &mut an.kind
            {
                *leader_attach = Some(att);
                *leader_tip = Some(tip);
            }
            id
        };
        let la = add_attached(&mut ed, "LeadA", LeaderAnchorMode::Vertex { index: 0 });
        let lc = add_attached(&mut ed, "LeadC", LeaderAnchorMode::Vertex { index: 2 });
        let lcd = add_attached(&mut ed, "LeadCD", LeaderAnchorMode::Edge { index: 2, t: 0.5 });

        ed.switch_floor(&f1_id);
        (ed, f1_id, f2_id, p_id, la, lc, lcd)
    };

    // 1. Feasible case: C = AxisY -> deleting A yields B(6,0), C(6,5), D(0,4), E(0,0), area=27 m²!
    {
        let (mut ed, _f1, f2_id, p_id, la, lc, lcd) = build_scene(VertexLock::AxisY);
        let before = ed.project.clone();
        let res = ed.remove_poly_vertex(&p_id, 0);
        println!("X4 remove_poly_vertex(0) [C=AxisY]: {res:?}");
        assert!(res.is_ok(), "X4 DEFECT: removing vertex 0 failed: {res:?}");

        let cur = match &ed.project.footprint(&p_id).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert_eq!(cur.len(), 4);
        assert!(cur[0].dist(pt(6.0, 0.0)) < 1e-6);
        assert!(cur[1].dist(pt(6.0, 5.0)) < 1e-6, "X4 expected C=(6,5), got {:?}", cur[1]);
        assert!(cur[2].dist(pt(0.0, 4.0)) < 1e-6);
        assert!(cur[3].dist(pt(0.0, 0.0)) < 1e-6);
        assert!((indep_signed_area(&cur).abs() - 27.0).abs() <= 5.0 * AREA_EPS);
        indep_verify_all_glues(&ed.project).unwrap();

        // Surviving BC glue must now reference edge 0!
        assert_eq!(ed.project.glues.len(), 1);
        let g = &ed.project.glues[0];
        let poly_edge = if g.a.fp_id == p_id { g.a.edge_index } else { g.b.edge_index };
        assert_eq!(poly_edge, 0, "X4 surviving BC glue must shift to edge 0");

        // Check Floor 2 leaders!
        let f2 = ed.project.floor(&f2_id).unwrap();
        let get_lead = |id: &str| {
            let an = f2.annotations.iter().find(|a| a.id == id).unwrap();
            match &an.kind {
                AnnotationKind::Text {
                    leader_tip,
                    leader_attach,
                    ..
                } => (*leader_tip, leader_attach.clone()),
                _ => unreachable!(),
            }
        };
        let (tip_a, att_a) = get_lead(&la);
        let (tip_c, att_c) = get_lead(&lc);
        let (tip_cd, att_cd) = get_lead(&lcd);
        println!("X4 Floor2 leaders after delete v0: A=({tip_a:?}, {att_a:?}), C=({tip_c:?}, {att_c:?}), CD=({tip_cd:?}, {att_cd:?})");
        assert!(att_a.is_none(), "X4 leader A must detach");
        assert!(tip_a.unwrap().dist(pt(2.0, -1.0)) < 1e-6, "X4 detached leader A tip must stay at (2,-1)");
        assert!(att_c.is_some(), "X4 leader C must stay attached");
        assert!(tip_c.unwrap().dist(pt(6.0, 5.0)) < 1e-6, "X4 leader C tip must follow C to (6,5), got {tip_c:?}");
        assert!(att_cd.is_some(), "X4 leader CD must stay attached");
        assert!(tip_cd.unwrap().dist(pt(3.0, 4.5)) < 1e-6, "X4 leader CD midpoint must reach (3,4.5), got {tip_cd:?}");

        // Export on Floor 2 succeeds cleanly
        let svg = render_svg(&ed.project, &f2_id, &AppSettings::default(), &ExportOptions::default()).unwrap();
        assert!(svg.contains("LeadC") && svg.contains("LeadCD"));

        // Single Undo restores everything identically
        assert!(ed.undo().is_some());
        assert!(semantic_project_eq(&ed.project, &before));
    }

    // 2. Over-constrained negative control: C = Fixed -> reject BEFORE touching leaders, glues, or locks!
    {
        let (mut ed, _f1, _f2, p_id, _la, _lc, _lcd) = build_scene(VertexLock::Fixed);
        let before = ed.project.clone();
        let res = ed.remove_poly_vertex(&p_id, 0);
        println!("X4 remove_poly_vertex(0) [C=Fixed]: {res:?}");
        assert!(res.is_err(), "X4 with C Fixed must reject");
        assert!(
            semantic_project_eq(&ed.project, &before),
            "X4 DEFECT: rejected remove_poly_vertex mutated leaders/glues/locks!"
        );
    }
}

#[test]
fn stress_run1_helper_smoke() {
    let square = pts_from(&[(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)]);
    assert_eq!(find_edge(&square, pt(2.0, 0.0), pt(2.0, 2.0)), 1);
    assert_eq!(Tool::Select, Tool::Select);
}

// =============================================================================
// RUN 2: G2, G3, G5, G7, G8, M1–M5
// =============================================================================

fn build_comb_polygon(n_teeth: usize) -> (Vec<Vec2>, Vec<usize>, usize, f64) {
    // Faces (10, 2i) -> (10, 2i+1), with x=7 recesses between consecutive faces.
    // Height H = 2n - 1, K = (0, H/2), initial area = 17n - 7.
    let h = (2 * n_teeth - 1) as f64;
    let mut pts = Vec::with_capacity(4 * n_teeth + 1);
    let mut face_edges = Vec::with_capacity(n_teeth);
    pts.push(pt(0.0, 0.0));
    for i in 0..n_teeth {
        let y0 = (2 * i) as f64;
        let y1 = y0 + 1.0;
        let edge_idx = pts.len();
        pts.push(pt(10.0, y0));
        pts.push(pt(10.0, y1));
        face_edges.push(edge_idx);
        if i + 1 < n_teeth {
            pts.push(pt(7.0, y1));
            pts.push(pt(7.0, y1 + 1.0));
        }
    }
    pts.push(pt(0.0, h));
    let k_idx = pts.len();
    pts.push(pt(0.0, h * 0.5));
    let expected_area = (17 * n_teeth - 7) as f64;
    (pts, face_edges, k_idx, expected_area)
}

#[test]
fn stress_run2_g2_comb_1_2_3_9_33_live_wall_sections() {
    let run_comb = |n_teeth: usize, linked_teeth: &[usize]| {
        let (pts, face_edges, k_idx, init_area) = build_comb_polygon(n_teeth);
        assert!(
            (indep_signed_area(&pts).abs() - init_area).abs() < 1e-6,
            "G2 builder area check failed for n={n_teeth}"
        );
        let h = (2 * n_teeth - 1) as f64;
        let mut locks = vec![VertexLock::Fixed; pts.len()];
        locks[k_idx] = VertexLock::AxisX;
        for &t in linked_teeth {
            let e = face_edges[t];
            locks[e] = VertexLock::AxisX;
            locks[(e + 1) % pts.len()] = VertexLock::AxisX;
        }
        let mut proj = Project::new_empty(format!("G2_n{n_teeth}"));
        let (poly_id, _) = add_poly_room(&mut proj, 0, "Comb", pts.clone(), true, locks);
        let (host_id, pr_host) = add_rect_room(&mut proj, 0, "Host", 10.0, 0.0, 14.0, h, false);
        let mut ed = EditorState::open(proj);
        for &t in linked_teeth {
            ed.glue_walls(
                WallRef { fp_id: poly_id.clone(), edge_index: face_edges[t] },
                WallRef { fp_id: host_id.clone(), edge_index: 3 },
            )
            .unwrap();
        }
        ed.viewport_mut().zoom = 100.0;
        ed.select_presence(&pr_host, false);
        let settings = no_snap_settings();
        let vp = ed.viewport();

        // Drag Host West side handle (x=10, y=H/2) to x=11
        let (sx0, sy0) = vp.w2s(pt(10.0, h * 0.5));
        let (sx1, sy1) = vp.w2s(pt(11.0, h * 0.5));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "G2 DEFECT n={n_teeth} linked={linked_teeth:?}: warning={:?}",
            ed.glue_drag_warning
        );
        let cur = match &ed.project.footprint(&poly_id).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        let expected_kx = 2.0 * (linked_teeth.len() as f64) * 1.0 / h;
        println!(
            "G2 n={n_teeth} m={}: K.x={:.6} (expected {:.6})",
            linked_teeth.len(),
            cur[k_idx].x,
            expected_kx
        );
        assert!(
            (cur[k_idx].x - expected_kx).abs() < 0.02,
            "G2 n={n_teeth} m={}: expected K.x={expected_kx:.4}, got {:.4}",
            linked_teeth.len(),
            cur[k_idx].x
        );
        for (ti, &e) in face_edges.iter().enumerate() {
            let expected_x = if linked_teeth.contains(&ti) { 11.0 } else { 10.0 };
            assert!((cur[e].x - expected_x).abs() < 0.02, "G2 tooth {ti} start x");
            assert!((cur[(e + 1) % cur.len()].x - expected_x).abs() < 0.02, "G2 tooth {ti} end x");
        }
        assert!((indep_signed_area(&cur).abs() - init_area).abs() <= 5.0 * AREA_EPS);
        indep_verify_all_glues(&ed.project).unwrap();
        ed.pointer_up();
    };

    run_comb(3, &[0, 1, 2]); // K.x = 1.2
    run_comb(3, &[2, 0]);    // reversed glue order, outer 2 only -> K.x = 0.8
    run_comb(3, &[1]);       // middle only -> K.x = 0.4
    run_comb(9, &[0, 4, 8]); // includes last tooth
    let all_33: Vec<usize> = (0..33).collect();
    run_comb(33, &all_33);
}

#[test]
fn stress_run2_g3_moving_wall_straddles_index_zero() {
    let base_pts = pts_from(&[
        (4.0, 0.0), // A (0) - AxisY
        (8.0, 0.0), // B (1) - AxisY
        (8.0, 4.0), // C (2) - AxisY (compensator)
        (0.0, 4.0), // D (3) - Fixed
        (0.0, 0.0), // E (4) - AxisY
    ]);
    let base_locks = [
        VertexLock::AxisY,
        VertexLock::AxisY,
        VertexLock::AxisY,
        VertexLock::Fixed,
        VertexLock::AxisY,
    ];
    assert!((indep_signed_area(&base_pts).abs() - 32.0).abs() < 1e-9);

    for shift in [0usize, 2] {
        // shift=0 starts at A; shift=2 starts at C
        let n = base_pts.len();
        let pts: Vec<Vec2> = (0..n).map(|i| base_pts[(i + shift) % n]).collect();
        let locks: Vec<VertexLock> = (0..n).map(|i| base_locks[(i + shift) % n]).collect();
        let idx_of = |orig_i: usize| (orig_i + n - shift) % n;
        let e_ea = find_edge(&pts, pt(0.0, 0.0), pt(4.0, 0.0));
        let e_ab = find_edge(&pts, pt(4.0, 0.0), pt(8.0, 0.0));

        let mut proj = Project::new_empty(format!("G3_shift{shift}"));
        let (p_id, _) = add_poly_room(&mut proj, 0, "G3Poly", pts.clone(), true, locks);
        let (drv_id, pr_drv) = add_rect_room(&mut proj, 0, "Driver", -1.0, -3.0, 9.0, 0.0, false);
        let mut ed = EditorState::open(proj);
        // Driver South edge (edge 2) sits on y=0
        ed.glue_walls(
            WallRef { fp_id: p_id.clone(), edge_index: e_ea },
            WallRef { fp_id: drv_id.clone(), edge_index: 2 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: p_id.clone(), edge_index: e_ab },
            WallRef { fp_id: drv_id.clone(), edge_index: 2 },
        )
        .unwrap();

        ed.viewport_mut().zoom = 100.0;
        ed.select_presence(&pr_drv, false);
        let settings = no_snap_settings();
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(pt(4.0, 0.0));
        let (sx1, sy1) = vp.w2s(pt(4.0, 1.0));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        println!(
            "G3 shift={shift}: warning={:?}, poly={:?}",
            ed.glue_drag_warning,
            ed.project.footprint(&p_id).unwrap().geometry
        );
        assert!(
            ed.glue_drag_warning.is_none(),
            "G3 DEFECT shift={shift}: warning={:?}",
            ed.glue_drag_warning
        );
        let cur = match &ed.project.footprint(&p_id).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert!(cur[idx_of(4)].dist(pt(0.0, 1.0)) < 0.02, "G3 E expected (0,1), got {:?}", cur[idx_of(4)]);
        assert!(cur[idx_of(0)].dist(pt(4.0, 1.0)) < 0.02, "G3 A expected (4,1), got {:?}", cur[idx_of(0)]);
        assert!(cur[idx_of(1)].dist(pt(8.0, 1.0)) < 0.02, "G3 B expected (8,1), got {:?}", cur[idx_of(1)]);
        assert!(cur[idx_of(2)].dist(pt(8.0, 6.0)) < 0.03, "G3 C expected (8,6), got {:?}", cur[idx_of(2)]);
        assert!(cur[idx_of(3)].dist(pt(0.0, 4.0)) < 1e-6, "G3 D must stay Fixed");
        assert!((indep_signed_area(&cur).abs() - 32.0).abs() <= 5.0 * AREA_EPS);
        indep_verify_all_glues(&ed.project).unwrap();
        ed.pointer_up();
    }
}

#[test]
fn stress_run2_g5_shared_corner_two_drivers_one_compensator() {
    let poly_pts = pts_from(&[
        (0.0, 3.0), // A (0) - AxisY
        (4.0, 3.0), // B (1) - Unlocked
        (4.0, 0.0), // C (2) - AxisX
        (8.0, 0.0), // D (3) - Fixed
        (8.0, 6.0), // E (4) - AxisX
        (0.0, 6.0), // F (5) - Fixed
    ]);
    let poly_locks = vec![
        VertexLock::AxisY,
        VertexLock::Unlocked,
        VertexLock::AxisX,
        VertexLock::Fixed,
        VertexLock::AxisX,
        VertexLock::Fixed,
    ];

    for swap_glue_order in [false, true] {
        let mut proj = Project::new_empty("G5");
        let (p_id, _) = add_poly_room(&mut proj, 0, "G5Poly", poly_pts.clone(), true, poly_locks.clone());
        let (r_id, pr_r_id) = add_rect_room(&mut proj, 0, "NotchRect", 0.0, 0.0, 4.0, 3.0, false);
        let (sup_x_id, _) = add_rect_room(&mut proj, 0, "SupX", -1.0, 4.5, 0.0, 5.5, false);
        let (sup_y_id, _) = add_rect_room(&mut proj, 0, "SupY", 6.5, -1.0, 7.5, 0.0, false);
        let mut ed = EditorState::open(proj);
        if !swap_glue_order {
            ed.glue_walls(
                WallRef { fp_id: r_id.clone(), edge_index: 2 },
                WallRef { fp_id: p_id.clone(), edge_index: 0 },
            ).unwrap();
            ed.glue_walls(
                WallRef { fp_id: r_id.clone(), edge_index: 1 },
                WallRef { fp_id: p_id.clone(), edge_index: 1 },
            ).unwrap();
        } else {
            ed.glue_walls(
                WallRef { fp_id: r_id.clone(), edge_index: 1 },
                WallRef { fp_id: p_id.clone(), edge_index: 1 },
            ).unwrap();
            ed.glue_walls(
                WallRef { fp_id: r_id.clone(), edge_index: 2 },
                WallRef { fp_id: p_id.clone(), edge_index: 0 },
            ).unwrap();
        }
        ed.glue_walls(
            WallRef { fp_id: p_id.clone(), edge_index: 5 },
            WallRef { fp_id: sup_x_id, edge_index: 1 },
        ).unwrap();
        ed.glue_walls(
            WallRef { fp_id: p_id.clone(), edge_index: 2 },
            WallRef { fp_id: sup_y_id, edge_index: 2 },
        ).unwrap();

        ed.viewport_mut().zoom = 100.0;
        ed.select_presence(&pr_r_id, false);
        let settings = no_snap_settings();
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(pt(4.0, 3.0));
        let (sx1, sy1) = vp.w2s(pt(5.0, 4.0));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        println!(
            "G5 (swap={swap_glue_order}): warning={:?}, poly={:?}",
            ed.glue_drag_warning,
            ed.project.footprint(&p_id).unwrap().geometry
        );
        assert!(
            ed.glue_drag_warning.is_none(),
            "G5 DEFECT (swap={swap_glue_order}): warning={:?}",
            ed.glue_drag_warning
        );
        let cur = match &ed.project.footprint(&p_id).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert!(cur[0].dist(pt(0.0, 4.0)) < 0.02, "G5 A expected (0,4), got {:?}", cur[0]);
        assert!(cur[1].dist(pt(5.0, 4.0)) < 0.02, "G5 B expected (5,4), got {:?}", cur[1]);
        assert!(cur[2].dist(pt(5.0, 0.0)) < 0.02, "G5 C expected (5,0), got {:?}", cur[2]);
        assert!(cur[4].dist(pt(32.0 / 3.0, 6.0)) < 0.05, "G5 E expected (10.667,6), got {:?}", cur[4]);
        assert!((indep_signed_area(&cur).abs() - 36.0).abs() <= 5.0 * AREA_EPS);
        indep_verify_all_glues(&ed.project).unwrap();
        ed.pointer_up();

        // Negative control: restore E to Fixed and request (5,4) -> full request is impossible!
        ed.undo();
        ed.set_vertex_lock(&p_id, 4, VertexLock::Fixed);
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        let cur_fixed = match &ed.project.footprint(&p_id).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert!(
            cur_fixed[1].dist(pt(5.0, 4.0)) > 0.05,
            "G5 negative control: with E Fixed, corner (5,4) is impossible"
        );
        indep_verify_all_glues(&ed.project).unwrap();
        ed.cancel_gesture();
    }
}

#[test]
fn stress_run2_g7_shallow_bevel_straddling_015_threshold() {
    for k in [19.0f64, 20.0f64] {
        let poly_pts = pts_from(&[
            (0.0, 0.0),   // A (0)
            (10.0, 0.0),  // B (1)
            (10.0, 3.0),  // C (2)
            (-k, 3.0),    // D (3)
        ]);
        // Support polygon covering 15%..35% from D toward A, extruded outward along (-3, -k) normalized to 1 m.
        let lerp = |a: Vec2, b: Vec2, t: f64| pt(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
        let p1 = lerp(pt(-k, 3.0), pt(0.0, 0.0), 0.15);
        let p2 = lerp(pt(-k, 3.0), pt(0.0, 0.0), 0.35);
        let nl = (-3.0f64).hypot(-k);
        let nx = -3.0 / nl;
        let ny = -k / nl;
        let sup_pts = vec![
            p1,
            p2,
            pt(p2.x + nx, p2.y + ny),
            pt(p1.x + nx, p1.y + ny),
        ];

        let mut proj = Project::new_empty(format!("G7_k{k}"));
        let (p_id, _) = add_poly_room(&mut proj, 0, "BevelPoly", poly_pts, false, vec![VertexLock::Unlocked; 4]);
        let (drv_id, pr_drv) = add_rect_room(&mut proj, 0, "Driver", 2.0, -2.0, 8.0, 0.0, false);
        let (sup_id, _) = add_poly_room(&mut proj, 0, "SlopeSup", sup_pts, false, vec![VertexLock::Fixed; 4]);

        let mut ed = EditorState::open(proj);
        // AB = edge 0 <-> Driver South = edge 2
        ed.glue_walls(
            WallRef { fp_id: p_id.clone(), edge_index: 0 },
            WallRef { fp_id: drv_id.clone(), edge_index: 2 },
        ).unwrap();
        // DA = edge 3 <-> SlopeSup edge 0 (p1->p2)
        ed.glue_walls(
            WallRef { fp_id: p_id.clone(), edge_index: 3 },
            WallRef { fp_id: sup_id.clone(), edge_index: 0 },
        ).unwrap();

        ed.viewport_mut().zoom = 100.0;
        ed.select_presence(&pr_drv, false);
        let settings = no_snap_settings();
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(pt(5.0, 0.0));
        let (sx1, sy1) = vp.w2s(pt(5.0, 1.0));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        println!(
            "G7 k={k}: warning={:?}, poly={:?}",
            ed.glue_drag_warning,
            ed.project.footprint(&p_id).unwrap().geometry
        );
        assert!(
            ed.glue_drag_warning.is_none(),
            "G7 DEFECT k={k}: shallow bevel drag failed: {:?}",
            ed.glue_drag_warning
        );
        let cur = match &ed.project.footprint(&p_id).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert!(
            cur[0].dist(pt(-k / 3.0, 1.0)) < 0.05,
            "G7 DEFECT k={k}: expected A=({:.4}, 1.0), got {:?}",
            -k / 3.0,
            cur[0]
        );
        assert!(cur[1].dist(pt(10.0, 1.0)) < 0.05);
        indep_verify_all_glues(&ed.project).unwrap();
        ed.pointer_up();
    }
}

#[test]
fn stress_run2_g8_cycle_of_links_on_one_line() {
    let mut proj = Project::new_empty("G8");
    let (a_id, pr_a) = add_rect_room(&mut proj, 0, "A", -4.0, 0.0, 0.0, 2.0, true);
    let (b_id, _) = add_rect_room(&mut proj, 0, "B", -4.0, 4.0, 0.0, 6.0, true);
    let (c_id, _) = add_rect_room(&mut proj, 0, "C", 0.0, 1.0, 4.0, 3.0, true);
    let (d_id, _) = add_rect_room(&mut proj, 0, "D", 0.0, 5.0, 4.0, 7.0, true);
    let mut ed = EditorState::open(proj);

    // Cycle A-C-B-D-A on x=0 (A,B East=1; C,D West=3)
    ed.glue_walls(WallRef { fp_id: a_id.clone(), edge_index: 1 }, WallRef { fp_id: c_id.clone(), edge_index: 3 }).unwrap();
    ed.glue_walls(WallRef { fp_id: c_id.clone(), edge_index: 3 }, WallRef { fp_id: b_id.clone(), edge_index: 1 }).unwrap();
    ed.glue_walls(WallRef { fp_id: b_id.clone(), edge_index: 1 }, WallRef { fp_id: d_id.clone(), edge_index: 3 }).unwrap();
    ed.glue_walls(WallRef { fp_id: d_id.clone(), edge_index: 3 }, WallRef { fp_id: a_id.clone(), edge_index: 1 }).unwrap();

    ed.viewport_mut().zoom = 100.0;
    ed.select_presence(&pr_a, false);
    let settings = no_snap_settings();
    let vp = ed.viewport();
    let (sx0, sy0) = vp.w2s(pt(0.0, 1.0));
    let (sx1, sy1) = vp.w2s(pt(0.5, 1.0));

    let push_a = |ed: &mut EditorState| {
        ed.select_presence(&pr_a, false);
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        assert!(ed.glue_drag_warning.is_none(), "G8 push failed: {:?}", ed.glue_drag_warning);
        ed.pointer_up();
    };

    // 1. Full cycle: all 4 move
    push_a(&mut ed);
    for (id, exp_w) in [(&a_id, 4.5), (&b_id, 4.5), (&c_id, 3.5), (&d_id, 3.5)] {
        let bb = ed.project.footprint(id).unwrap().geometry.bbox();
        assert!((bb.w - exp_w).abs() < 0.02, "G8 cycle {id}: w={}", bb.w);
        assert!((bb.h - 8.0 / bb.w).abs() < 0.02, "G8 cycle {id}: h={}", bb.h);
    }
    indep_verify_all_glues(&ed.project).unwrap();

    // 2. Undo, cut ONLY A-D, retry -> remaining path still connects all 4!
    ed.undo();
    let g_ad = ed.project.glues.iter().find(|g|
        (g.a.fp_id == a_id && g.b.fp_id == d_id) || (g.a.fp_id == d_id && g.b.fp_id == a_id)
    ).unwrap().id.clone();
    ed.unglue(&g_ad);
    push_a(&mut ed);
    for (id, exp_w) in [(&a_id, 4.5), (&b_id, 4.5), (&c_id, 3.5), (&d_id, 3.5)] {
        let bb = ed.project.footprint(id).unwrap().geometry.bbox();
        assert!((bb.w - exp_w).abs() < 0.02, "G8 cut A-D {id}: w={}", bb.w);
    }

    // 3. Undo push, cut B-C as well -> ONLY A and C respond; B and D stay untouched!
    ed.undo();
    let g_bc = ed.project.glues.iter().find(|g|
        (g.a.fp_id == b_id && g.b.fp_id == c_id) || (g.a.fp_id == c_id && g.b.fp_id == b_id)
    ).unwrap().id.clone();
    ed.unglue(&g_bc);
    push_a(&mut ed);
    assert!((ed.project.footprint(&a_id).unwrap().geometry.bbox().w - 4.5).abs() < 0.02);
    assert!((ed.project.footprint(&c_id).unwrap().geometry.bbox().w - 3.5).abs() < 0.02);
    assert!((ed.project.footprint(&b_id).unwrap().geometry.bbox().w - 4.0).abs() < 1e-6);
    assert!((ed.project.footprint(&d_id).unwrap().geometry.bbox().w - 4.0).abs() < 1e-6);
}

#[test]
fn stress_run2_m1_oblique_midpoint_iso_area_rail() {
    let orig = pts_from(&[(0.0, 0.0), (4.0, 0.0), (6.0, 3.0), (-1.0, 5.0)]);
    assert!((indep_signed_area(&orig).abs() - 22.5).abs() < 1e-9);
    let locks = vec![
        VertexLock::Unlocked,
        VertexLock::Unlocked,
        VertexLock::Fixed,
        VertexLock::Fixed,
    ];

    for reversed in [false, true] {
        let mut pts = orig.clone();
        let mut lks = locks.clone();
        if reversed {
            pts.reverse();
            lks.reverse();
        }
        let ab_edge = find_edge(&pts, pt(0.0, 0.0), pt(4.0, 0.0));
        let idx_a = pts.iter().position(|p| p.dist(pt(0.0, 0.0)) < 1e-6).unwrap();
        let idx_b = pts.iter().position(|p| p.dist(pt(4.0, 0.0)) < 1e-6).unwrap();

        let mut no_snap = architect_core::geometry::NoSnap;
        let res = ShapeGeometry::drag_handle_with_constraints(
            &ShapeGeometry::Poly { pts: pts.clone() },
            architect_core::geometry::HandleId::PolyMid(ab_edge),
            pt(3.2, 0.35),
            pt(2.0, 0.0),
            true,
            22.5,
            &mut no_snap,
            &lks,
            0,
            false,
        );
        assert!(!res.rejected, "M1 reversed={reversed} rejected: {:?}", res.reject_reason);
        let cur = match res.geometry {
            ShapeGeometry::Poly { pts } => pts,
            _ => unreachable!(),
        };
        println!("M1 reversed={reversed}: A={:?}, B={:?}", cur[idx_a], cur[idx_b]);
        assert!(cur[idx_a].dist(pt(1.1, -0.2)) < 1e-6);
        assert!(cur[idx_b].dist(pt(5.1, -0.2)) < 1e-6);
        assert!((cur[idx_a].dist(cur[idx_b]) - 4.0).abs() < 1e-6);
        assert!((indep_signed_area(&cur).abs() - 22.5).abs() <= 5.0 * AREA_EPS);
    }
}

#[test]
fn stress_run2_m2_shift_toggle_50_times_midpoint_no_drift() {
    let mut proj = Project::new_empty("M2");
    let mut tri = Footprint::new(
        "M2Tri",
        ShapeGeometry::Tri {
            v: [pt(0.0, 0.0), pt(4.0, 0.0), pt(0.0, 3.0)],
        },
    );
    tri.area_lock = true;
    tri.area_target = Some(6.0);
    tri.vertex_locks = vec![VertexLock::Fixed, VertexLock::AxisX, VertexLock::AxisY];
    tri.vertex_locks_manual = vec![true; 3];
    let tid = tri.id.clone();
    let pr = Presence::new(&tid, PresenceRole::Occupied);
    let pr_id = pr.id.clone();
    proj.footprints.push(tri);
    proj.floors[0].rooms.push(pr);

    let mut ed = EditorState::open(proj);
    ed.viewport_mut().zoom = 100.0;
    ed.select_presence(&pr_id, false);
    let settings = no_snap_settings();
    let vp = ed.viewport();
    let (sx0, sy0) = vp.w2s(pt(2.0, 0.0));
    let (sx1, sy1) = vp.w2s(pt(3.0, 0.0));

    ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
    for _ in 0..50 {
        ed.shift_held = false;
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        let v_norm = match ed.project.footprint(&tid).unwrap().geometry {
            ShapeGeometry::Tri { v } => v,
            _ => unreachable!(),
        };
        assert!(v_norm[0].dist(pt(1.0, 0.0)) < 0.02, "M2 normal A={:?}", v_norm[0]);
        assert!(v_norm[1].dist(pt(5.0, 0.0)) < 0.02, "M2 normal B={:?}", v_norm[1]);
        assert!(v_norm[2].dist(pt(0.0, 3.0)) < 1e-6, "M2 normal C={:?}", v_norm[2]);

        ed.shift_held = true;
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        let v_shift = match ed.project.footprint(&tid).unwrap().geometry {
            ShapeGeometry::Tri { v } => v,
            _ => unreachable!(),
        };
        assert!(v_shift[0].dist(pt(0.0, 0.0)) < 1e-6, "M2 shift A={:?}", v_shift[0]);
        assert!(v_shift[1].dist(pt(6.0, 0.0)) < 0.02, "M2 shift B={:?}", v_shift[1]);
        assert!(v_shift[2].dist(pt(0.0, 2.0)) < 0.02, "M2 shift C={:?}", v_shift[2]);
    }
    ed.shift_held = false;
    ed.cancel_gesture();
    assert_eq!(ed.history.undo_len(), 0);
}

#[test]
fn stress_run2_m3_shift_midpoint_crossing_holds_and_resumes_without_swap() {
    let orig = pts_from(&[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)]);
    let locks = vec![
        VertexLock::AxisCustom { angle_rad: std::f64::consts::FRAC_PI_4 },
        VertexLock::AxisCustom { angle_rad: 3.0 * std::f64::consts::FRAC_PI_4 },
        VertexLock::Fixed,
        VertexLock::Fixed,
    ];
    let mut proj = Project::new_empty("M3");
    let (pid, pr_id) = add_poly_room(&mut proj, 0, "M3Square", orig.clone(), false, locks.clone());
    let mut ed = EditorState::open(proj);
    ed.viewport_mut().zoom = 100.0;
    ed.select_presence(&pr_id, false);
    ed.enter_poly_vertex_edit(&pid);
    let settings = no_snap_settings();
    let vp = ed.viewport();
    let (sx0, sy0) = vp.w2s(pt(2.0, 0.0));

    ed.shift_held = true;
    ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);

    // y = 1.0 -> A=(1,1), B=(3,1)
    let (sx, sy) = vp.w2s(pt(2.0, 1.0));
    ed.pointer_move(f64::from(sx), f64::from(sy), &settings);
    let p_y1 = match &ed.project.footprint(&pid).unwrap().geometry {
        ShapeGeometry::Poly { pts } => pts.clone(),
        _ => unreachable!(),
    };
    assert!(p_y1[0].dist(pt(1.0, 1.0)) < 0.02 && p_y1[1].dist(pt(3.0, 1.0)) < 0.02);

    // y = 1.9 -> legal (0.2 m wall)
    let (sx, sy) = vp.w2s(pt(2.0, 1.9));
    ed.pointer_move(f64::from(sx), f64::from(sy), &settings);
    let p_y19 = match &ed.project.footprint(&pid).unwrap().geometry {
        ShapeGeometry::Poly { pts } => pts.clone(),
        _ => unreachable!(),
    };
    assert!(p_y19[0].dist(pt(1.9, 1.9)) < 0.02 && p_y19[1].dist(pt(2.1, 1.9)) < 0.02);

    // y = 2.0 (vanishes) and y = 2.5 (crosses) -> MUST hold last legal p_y19!
    for bad_y in [2.0, 2.5] {
        let (sx, sy) = vp.w2s(pt(2.0, bad_y));
        ed.pointer_move(f64::from(sx), f64::from(sy), &settings);
        let cur = match &ed.project.footprint(&pid).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert_eq!(cur, p_y19, "M3 invalid y={bad_y} must hold last legal preview");
    }

    // Resume at y = 1.0 -> A=(1,1), B=(3,1) without swapping vertex IDs or locks
    let (sx, sy) = vp.w2s(pt(2.0, 1.0));
    ed.pointer_move(f64::from(sx), f64::from(sy), &settings);
    let p_res = match &ed.project.footprint(&pid).unwrap().geometry {
        ShapeGeometry::Poly { pts } => pts.clone(),
        _ => unreachable!(),
    };
    assert!(p_res[0].dist(pt(1.0, 1.0)) < 0.02 && p_res[1].dist(pt(3.0, 1.0)) < 0.02);
    ed.pointer_up();
    assert_eq!(ed.project.footprint(&pid).unwrap().vertex_locks, locks);
}

#[test]
fn stress_run2_m4_two_custom_axes_almost_parallel_to_wall() {
    let orig = pts_from(&[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)]);
    let mut no_snap = architect_core::geometry::NoSnap;
    for deg in [0.0f64, 0.04, -0.04, 0.08, -0.08] {
        let theta = deg.to_radians();
        for flip_b in [false, true] {
            let theta_b = if flip_b { theta + std::f64::consts::PI } else { theta };
            let locks = vec![
                VertexLock::AxisCustom { angle_rad: theta },
                VertexLock::AxisCustom { angle_rad: theta_b },
                VertexLock::Fixed,
                VertexLock::Fixed,
            ];
            let target_mid = pt(6.0, 4.0 * theta.tan());
            let res = ShapeGeometry::drag_handle_with_constraints(
                &ShapeGeometry::Poly { pts: orig.clone() },
                architect_core::geometry::HandleId::PolyMid(0),
                target_mid,
                pt(2.0, 0.0),
                false,
                16.0,
                &mut no_snap,
                &locks,
                0,
                true,
            );
            assert!(!res.rejected, "M4 deg={deg} flip_b={flip_b} rejected: {:?}", res.reject_reason);
            let cur = match res.geometry {
                ShapeGeometry::Poly { pts } => pts,
                _ => unreachable!(),
            };
            let exp_a = pt(4.0, 4.0 * theta.tan());
            let exp_b = pt(8.0, 4.0 * theta.tan());
            let err_a = cur[0].dist(exp_a);
            let err_b = cur[1].dist(exp_b);
            println!("M4 deg={deg:+.2} flip_b={flip_b}: A={:?} (err={:.6} m), B={:?} (err={:.6} m)", cur[0], err_a, cur[1], err_b);
            assert!(
                err_a < 1e-6 && err_b < 1e-6,
                "M4 DEFECT deg={deg} flip_b={flip_b}: silently reinterpreted user axis (err_a={err_a:.6} m, err_b={err_b:.6} m)"
            );
        }
    }
}

#[test]
fn stress_run2_m5_m2p_override_into_forbidden_interval() {
    use architect_core::editor::FreeDrawSnapOverride;

    let s6_pts = pts_from(&[
        (0.0, 0.0),
        (2.0, 4.0),  // B (idx 1, only unlocked vertex)
        (4.0, 0.0),
        (13.0, 0.0),
        (13.0, 5.0),
        (6.0, 5.0),
        (6.0, 3.0),
        (5.0, 3.0),
        (5.0, 6.0),
        (14.0, 6.0),
        (14.0, -2.0),
        (0.0, -2.0),
    ]);
    assert!((indep_signed_area(&s6_pts).abs() - 52.0).abs() < 1e-9);
    let mut locks = vec![VertexLock::Fixed; s6_pts.len()];
    locks[1] = VertexLock::Unlocked;

    let build = || {
        let mut proj = Project::new_empty("M5");
        let (pid, pr_id) = add_poly_room(&mut proj, 0, "S6Poly", s6_pts.clone(), true, locks.clone());
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().zoom = 100.0;
        ed.select_presence(&pr_id, false);
        ed.enter_poly_vertex_edit(&pid);
        (ed, pid)
    };

    let settings = no_snap_settings();

    // 1. Forbidden M2P pair (3,4) & (8,4) -> midpoint (5.5,4) must NOT enter committed geometry!
    {
        let (mut ed, pid) = build();
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(pt(2.0, 4.0));
        // Click-release on vertex B to arm click_move
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_up();
        // Move B to legal preview (4.9, 4.0)
        let (sxl, syl) = vp.w2s(pt(4.9, 4.0));
        ed.pointer_move(f64::from(sxl), f64::from(syl), &settings);
        let at_49 = ed.project.footprint(&pid).unwrap().geometry.clone();

        // Invoke Mid Between 2 Points override
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
            first_pt: None,
            preview_pt: pt(4.9, 4.0),
        }));
        let (p1x, p1y) = vp.w2s(pt(3.0, 4.0));
        let (p2x, p2y) = vp.w2s(pt(8.0, 4.0));
        ed.pointer_down(f64::from(p1x), f64::from(p1y), false, false, &settings);
        assert_eq!(ed.history.undo_len(), 0, "M5 first M2P pick must not commit");
        ed.pointer_down(f64::from(p2x), f64::from(p2y), false, false, &settings);
        let cur = match &ed.project.footprint(&pid).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        println!("M5 bad pair (5.5,4): B={:?}, undo_len={}, rejected={}", cur[1], ed.history.undo_len(), ed.poly_drag_rejected);
        indep_check_simple(&cur, 1e-3).expect("M5 DEFECT: forbidden midpoint (5.5,4) entered geometry!");
        assert_eq!(ed.project.footprint(&pid).unwrap().geometry, at_49);
        assert_eq!(ed.history.undo_len(), 0, "M5 forbidden M2P pair must NOT commit!");
        ed.cancel_gesture();
    }

    // 2. Legal M2P pair (3,4) & (5,4) -> midpoint (4,4) commits cleanly!
    {
        let (mut ed, pid) = build();
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(pt(2.0, 4.0));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_up();
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
            first_pt: None,
            preview_pt: pt(2.0, 4.0),
        }));
        let (p1x, p1y) = vp.w2s(pt(3.0, 4.0));
        let (p2x, p2y) = vp.w2s(pt(5.0, 4.0));
        ed.pointer_down(f64::from(p1x), f64::from(p1y), false, false, &settings);
        ed.pointer_down(f64::from(p2x), f64::from(p2y), false, false, &settings);
        let cur = match &ed.project.footprint(&pid).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert!(cur[1].dist(pt(4.0, 4.0)) < 0.02, "M5 legal pair expected B=(4,4), got {:?}", cur[1]);
        assert_eq!(ed.history.undo_len(), 1);
        assert!(ed.free_draw_snap_override.is_none());
    }

    // 3. Cancel after first pick -> zero history, no stale override
    {
        let (mut ed, pid) = build();
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(pt(2.0, 4.0));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_up();
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
            first_pt: None,
            preview_pt: pt(2.0, 4.0),
        }));
        let (p1x, p1y) = vp.w2s(pt(3.0, 4.0));
        ed.pointer_down(f64::from(p1x), f64::from(p1y), false, false, &settings);
        ed.cancel_gesture();
        assert_eq!(ed.history.undo_len(), 0);
        assert!(ed.free_draw_snap_override.is_none(), "M5 cancel must clear M2P override");
        assert_eq!(ed.project.footprint(&pid).unwrap().geometry, ShapeGeometry::Poly { pts: s6_pts });
    }
}

// =============================================================================
// RUN 3: S5–S7, X1–X3, X5, X6
// =============================================================================

#[test]
fn stress_run3_s5_tiny_perturbation_must_not_spike_200m() {
    for delta in [0.0f64, 0.0001, -0.0001] {
        let orig = pts_from(&[
            (0.0, 2.0),              // A (0) - AxisY
            (2.0, 0.0),              // B (1) - AxisX
            (4.0, 2.0),              // C (2) - Fixed
            (2.0 + 2.0 * delta, 4.0),// D (3) - Fixed
        ]);
        assert!((indep_signed_area(&orig).abs() - 8.0).abs() < 1e-9);
        let locks = vec![
            VertexLock::AxisY,
            VertexLock::AxisX,
            VertexLock::Fixed,
            VertexLock::Fixed,
        ];
        let sol = solve_polygon_area_lock(&orig, &orig, &[false; 4], &locks, 7.98, MIN_POLY_AREA);
        assert!(sol.exact, "S5 delta={delta} must succeed: {:?}", sol.failure_reason);
        indep_check_polygon_solution(&orig, &orig, &sol.pts, &locks, &[false; 4], 7.98).unwrap();
        let disp_a = sol.pts[0].dist(orig[0]);
        let disp_b = sol.pts[1].dist(orig[1]);
        let max_disp = disp_a.max(disp_b);
        println!(
            "S5 delta={delta:+.4}: stage={:?}, dA={disp_a:.6} m, dB={disp_b:.6} m (A={:?}, B={:?})",
            sol.stage, sol.pts[0], sol.pts[1]
        );
        assert!(
            max_disp <= 1.0,
            "S5 QUALITY REGRESSION delta={delta:+.4}: solver spiked by {max_disp:.2} m (stage={:?}) when a ~0.20 m exact solution exists!",
            sol.stage
        );
    }
}

#[test]
fn stress_run3_s6_constant_area_rail_through_obstacle() {
    let orig = pts_from(&[
        (0.0, 0.0),
        (2.0, 4.0),  // B (1) - only Unlocked vertex
        (4.0, 0.0),
        (13.0, 0.0),
        (13.0, 5.0),
        (6.0, 5.0),
        (6.0, 3.0),
        (5.0, 3.0),
        (5.0, 6.0),
        (14.0, 6.0),
        (14.0, -2.0),
        (0.0, -2.0),
    ]);
    assert!((indep_signed_area(&orig).abs() - 52.0).abs() < 1e-9);
    let mut locks = vec![VertexLock::Fixed; orig.len()];
    locks[1] = VertexLock::Unlocked;

    let mut no_snap = architect_core::geometry::NoSnap;
    let legal_xs = [2.0, 4.9, 8.1, 10.0];
    let illegal_xs = [5.0, 5.5, 6.0, 7.0, 8.0];

    for &x in &legal_xs {
        let res = ShapeGeometry::drag_handle_with_constraints(
            &ShapeGeometry::Poly { pts: orig.clone() },
            architect_core::geometry::HandleId::Vertex(1),
            pt(x, 4.0),
            pt(2.0, 4.0),
            true,
            52.0,
            &mut no_snap,
            &locks,
            0,
            false,
        );
        assert!(!res.rejected, "S6 legal B.x={x} was falsely rejected: {:?}", res.reject_reason);
        let cur = match res.geometry {
            ShapeGeometry::Poly { pts } => pts,
            _ => unreachable!(),
        };
        assert!(cur[1].dist(pt(x, 4.0)) < 1e-6);
        indep_check_simple(&cur, 1e-3).unwrap();
    }

    for &x in &illegal_xs {
        let res = ShapeGeometry::drag_handle_with_constraints(
            &ShapeGeometry::Poly { pts: orig.clone() },
            architect_core::geometry::HandleId::Vertex(1),
            pt(x, 4.0),
            pt(2.0, 4.0),
            true,
            52.0,
            &mut no_snap,
            &locks,
            0,
            false,
        );
        println!("S6 illegal B.x={x}: rejected={}, reason={:?}", res.rejected, res.reject_reason);
        assert!(
            res.rejected,
            "S6 DEFECT: illegal crossing/touching row B.x={x} was ACCEPTED!"
        );
    }

    // EditorState sweep: stop on obstacle, retreat, continue past it, and direct jump 2 -> 10
    let mut proj = Project::new_empty("S6Editor");
    let (pid, pr_id) = add_poly_room(&mut proj, 0, "S6Poly", orig.clone(), true, locks);
    let mut ed = EditorState::open(proj);
    ed.viewport_mut().zoom = 100.0;
    ed.select_presence(&pr_id, false);
    ed.enter_poly_vertex_edit(&pid);
    let settings = no_snap_settings();
    let vp = ed.viewport();
    let (sx0, sy0) = vp.w2s(pt(2.0, 4.0));
    ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);

    let (sx49, sy49) = vp.w2s(pt(4.9, 4.0));
    ed.pointer_move(f64::from(sx49), f64::from(sy49), &settings);
    let at_49 = ed.project.footprint(&pid).unwrap().geometry.clone();
    for &bad_x in &illegal_xs {
        let (sxb, syb) = vp.w2s(pt(bad_x, 4.0));
        ed.pointer_move(f64::from(sxb), f64::from(syb), &settings);
        assert_eq!(ed.project.footprint(&pid).unwrap().geometry, at_49, "S6 must hold last valid at B.x={bad_x}");
    }
    // Continue past obstacle to 10.0 -> resumes cleanly
    let (sx10, sy10) = vp.w2s(pt(10.0, 4.0));
    ed.pointer_move(f64::from(sx10), f64::from(sy10), &settings);
    let at_10 = match &ed.project.footprint(&pid).unwrap().geometry {
        ShapeGeometry::Poly { pts } => pts.clone(),
        _ => unreachable!(),
    };
    assert!(at_10[1].dist(pt(10.0, 4.0)) < 0.02);
    ed.pointer_up();
    assert_eq!(ed.history.undo_len(), 1);
}

#[test]
fn stress_run3_s7_extreme_exact_solution_hundreds_of_metres_away() {
    let orig = vec![pt(0.0, 0.0), pt(6.0, 0.0), pt(3.0, 2.0)];
    let mut prop = orig.clone();
    prop[1] = pt(6.06, 0.0);
    let fm = [false, true, false];

    for deg in [0.005f64, -0.005, 0.001, -0.001] {
        let theta = deg.to_radians();
        let locks = vec![
            VertexLock::Fixed,
            VertexLock::Unlocked,
            VertexLock::AxisCustom { angle_rad: theta },
        ];
        let sol = solve_polygon_area_lock(&orig, &prop, &fm, &locks, 6.0, 0.05);
        println!(
            "S7 deg={deg:+.3}: exact={}, stage={:?}, C={:?}, err={:?}",
            sol.exact, sol.stage, sol.pts[2], sol.failure_reason
        );
        // Never produce NaN, off-axis drift, sign reversal, or invalid geometry
        assert!(sol.pts.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
        if sol.exact {
            indep_check_polygon_solution(&orig, &prop, &sol.pts, &locks, &fm, 6.0).unwrap();
        }
        // At ±0.001°, the exact apex (~±1131.57 m) trips the 1e-4 near-foldback guard and MUST reject!
        if deg.abs() <= 0.0015 {
            assert!(
                !sol.exact,
                "S7 DEFECT deg={deg:+.3}: near-foldback at ~1131 m must be rejected!"
            );
        }
    }
}

#[test]
fn stress_run3_x1_long_wall_must_not_create_normalized_parameter_dead_zone() {
    for wall_len in [10.0f64, 100.0, 1000.0] {
        for reversed in [false, true] {
            let mut wall_pts = pts_from(&[
                (0.0, 0.0),
                (wall_len, 0.0),
                (wall_len, -5.0),
                (0.0, -5.0),
            ]);
            if reversed {
                wall_pts.reverse();
            }
            let mut proj = Project::new_empty(format!("X1_L{wall_len}"));
            let _ = add_poly_room(&mut proj, 0, "LongWall", wall_pts, false, vec![VertexLock::Unlocked; 4]);
            let tri = Footprint::new(
                "Tri",
                ShapeGeometry::Tri {
                    v: [pt(0.005, 0.0), pt(3.0, 2.0), pt(1.0, 3.0)],
                },
            );
            let tid = tri.id.clone();
            let pr_t = Presence::new(&tid, PresenceRole::Occupied);
            proj.footprints.push(tri);
            proj.floors[0].rooms.push(pr_t);

            let mut ed = EditorState::open(proj);
            ed.refresh_all_floors_auto_vertex_locks();
            let stored = ed.project.footprint(&tid).unwrap().vertex_lock(0);
            let preview = ed.preview_auto_vertex_lock(&tid, 0);
            println!("X1 L={wall_len} rev={reversed}: stored={stored:?}, preview={preview:?}");
            assert_eq!(
                stored,
                VertexLock::AxisX,
                "X1 DEFECT L={wall_len} rev={reversed}: vertex 5 mm from corner fell into normalized t dead zone (got {stored:?})"
            );
            assert_eq!(preview, VertexLock::AxisX);
        }
    }

    // Controls at L=100: (0.0005, 0) -> Fixed (1 mm corner tol), (0.005, 0.005) -> Unlocked
    let mut proj = Project::new_empty("X1Controls");
    let _ = add_rect_room(&mut proj, 0, "Wall100", 0.0, -5.0, 100.0, 0.0, false);
    let tri_near = Footprint::new("Near", ShapeGeometry::Tri { v: [pt(0.0005, 0.0), pt(3.0, 2.0), pt(1.0, 3.0)] });
    let tri_far = Footprint::new("Far", ShapeGeometry::Tri { v: [pt(0.005, 0.005), pt(3.0, 2.0), pt(1.0, 3.0)] });
    let (id_n, id_f) = (tri_near.id.clone(), tri_far.id.clone());
    proj.floors[0].rooms.push(Presence::new(&id_n, PresenceRole::Occupied));
    proj.floors[0].rooms.push(Presence::new(&id_f, PresenceRole::Occupied));
    proj.footprints.extend([tri_near, tri_far]);
    let mut ed = EditorState::open(proj);
    ed.refresh_all_floors_auto_vertex_locks();
    assert_eq!(ed.project.footprint(&id_n).unwrap().vertex_lock(0), VertexLock::Fixed);
    assert_eq!(ed.project.footprint(&id_f).unwrap().vertex_lock(0), VertexLock::Unlocked);
}

#[test]
fn stress_run3_x2_multi_floor_reference_deduplication_and_averaging() {
    let make_angled_bar = |deg: f64, reverse_wall: bool| -> Vec<Vec2> {
        let th = deg.to_radians();
        let (s, c) = th.sin_cos();
        // 10 m wall centered at (0,0), extruded 2 m along normal (-s, c)
        let a = pt(-5.0 * c, -5.0 * s);
        let b = pt(5.0 * c, 5.0 * s);
        let nx = -s * 2.0;
        let ny = c * 2.0;
        let mut pts = vec![a, b, pt(b.x + nx, b.y + ny), pt(a.x + nx, a.y + ny)];
        if reverse_wall {
            pts.reverse();
        }
        pts
    };

    for rev_v in [false, true] {
        let mut proj = Project::new_empty("X2");
        let f1_id = proj.floors[0].id.clone();
        // Shared polygon P = (0,0) on all 3 floors
        let poly_p = Footprint::new(
            "PolyP",
            ShapeGeometry::Poly {
                pts: pts_from(&[(0.0, 0.0), (4.0, -3.0), (4.0, -5.0), (-2.0, -5.0)]),
            },
        );
        let pid = poly_p.id.clone();
        proj.footprints.push(poly_p);
        proj.floors[0].rooms.push(Presence::new(&pid, PresenceRole::Occupied));

        // Neighbour U (+0.4°) on all 3 floors
        let u_fp = Footprint::new("U", ShapeGeometry::Poly { pts: make_angled_bar(0.4, false) });
        let uid = u_fp.id.clone();
        proj.footprints.push(u_fp);
        proj.floors[0].rooms.push(Presence::new(&uid, PresenceRole::Occupied));

        let mut ed = EditorState::open(proj);
        ed.add_floor();
        let f2_id = ed.active_floor_id.clone();
        ed.add_floor();
        let f3_id = ed.active_floor_id.clone();

        ed.switch_floor(&f1_id);
        ed.show_on_other_floors(&pid, &[
            (f2_id.clone(), PresenceRole::Occupied),
            (f3_id.clone(), PresenceRole::Occupied),
        ]);
        ed.show_on_other_floors(&uid, &[
            (f2_id.clone(), PresenceRole::Occupied),
            (f3_id.clone(), PresenceRole::Occupied),
        ]);

        // Neighbour V (-0.4°) on Floor 3 ONLY
        ed.switch_floor(&f3_id);
        let v_fp = Footprint::new("V", ShapeGeometry::Poly { pts: make_angled_bar(-0.4, rev_v) });
        let vid = v_fp.id.clone();
        ed.project.footprints.push(v_fp);
        ed.project.floor_mut(&f3_id).unwrap().rooms.push(Presence::new(&vid, PresenceRole::Occupied));
        ed.refresh_all_floors_auto_vertex_locks();

        let lk = ed.project.footprint(&pid).unwrap().vertex_lock(0);
        println!("X2 rev_v={rev_v} (U on 3 floors +0.4°, V on F3 -0.4°): inferred={lk:?}");
        assert_eq!(lk, VertexLock::AxisX, "X2: U must count once so (+0.4° + -0.4°)/2 = AxisX");

        // Add vertical wall through P on Floor 2 -> Fixed everywhere
        ed.switch_floor(&f2_id);
        let w_fp = Footprint::new("VertW", ShapeGeometry::Poly { pts: make_angled_bar(90.0, false) });
        let wid = w_fp.id.clone();
        let before_vert = ed.project.clone();
        ed.project.footprints.push(w_fp);
        ed.project.floor_mut(&f2_id).unwrap().rooms.push(Presence::new(&wid, PresenceRole::Occupied));
        ed.refresh_all_floors_auto_vertex_locks();
        assert_eq!(ed.project.footprint(&pid).unwrap().vertex_lock(0), VertexLock::Fixed);

        // Manual Unlocked takes precedence, returning to Automatic immediately restores Fixed!
        ed.set_vertex_lock(&pid, 0, VertexLock::Unlocked);
        ed.refresh_all_floors_auto_vertex_locks();
        assert_eq!(ed.project.footprint(&pid).unwrap().vertex_lock(0), VertexLock::Unlocked);
        ed.set_vertex_lock_automatic(&pid, 0);
        assert_eq!(ed.project.footprint(&pid).unwrap().vertex_lock(0), VertexLock::Fixed);
        let _ = before_vert;
    }
}

#[test]
fn stress_run3_x3_copy_middle_of_glued_chain_isolation() {
    for rev_select in [false, true] {
        let mut proj = Project::new_empty("X3");
        let f1_id = proj.floors[0].id.clone();
        let (a_id, _) = add_rect_room(&mut proj, 0, "A", 0.0, 0.0, 3.0, 3.0, false);
        let (b_id, pr_b) = add_rect_room(&mut proj, 0, "B", 3.0, 0.0, 6.0, 3.0, false);
        let (c_id, pr_c) = add_rect_room(&mut proj, 0, "C", 6.0, 0.0, 9.0, 3.0, false);
        let (d_id, _) = add_rect_room(&mut proj, 0, "D", 9.0, 0.0, 12.0, 3.0, false);

        let mut ed = EditorState::open(proj);
        ed.add_floor();
        let f2_id = ed.active_floor_id.clone();
        ed.switch_floor(&f1_id);
        ed.show_on_other_floors(&b_id, &[(f2_id.clone(), PresenceRole::Occupied)]);

        // Glue A-B, B-C, C-D
        ed.glue_walls(WallRef { fp_id: a_id.clone(), edge_index: 1 }, WallRef { fp_id: b_id.clone(), edge_index: 3 }).unwrap();
        ed.glue_walls(WallRef { fp_id: b_id.clone(), edge_index: 1 }, WallRef { fp_id: c_id.clone(), edge_index: 3 }).unwrap();
        ed.glue_walls(WallRef { fp_id: c_id.clone(), edge_index: 1 }, WallRef { fp_id: d_id.clone(), edge_index: 3 }).unwrap();

        // Select ONLY B and C on Floor 1
        if !rev_select {
            ed.select_presence(&pr_b, false);
            ed.select_presence(&pr_c, true);
        } else {
            ed.select_presence(&pr_c, false);
            ed.select_presence(&pr_b, true);
        }
        assert!(ed.copy_selection().is_some());
        let settings = no_snap_settings();
        ed.begin_paste(&settings);
        ed.update_paste_preview(pt(20.0, 20.0), &settings);
        assert!(ed.commit_paste().is_some());

        // Identify the 2 pasted footprints by ID (not in {a,b,c,d})
        let orig_ids = [&a_id, &b_id, &c_id, &d_id];
        let pasted_fps: Vec<String> = ed
            .project
            .footprints
            .iter()
            .filter(|fp| !orig_ids.contains(&&fp.id))
            .map(|fp| fp.id.clone())
            .collect();
        assert_eq!(pasted_fps.len(), 2, "X3 must create 2 new footprint IDs");

        // Floor 2 must still have ONLY original B!
        assert_eq!(ed.project.floor(&f2_id).unwrap().rooms.len(), 1);
        assert_eq!(ed.project.floor(&f2_id).unwrap().rooms[0].fp_id, b_id);

        // Count glues involving pasted footprints: MUST be exactly 1 internal B'-C' glue!
        let pasted_glues: Vec<_> = ed
            .project
            .glues
            .iter()
            .filter(|g| pasted_fps.contains(&g.a.fp_id) || pasted_fps.contains(&g.b.fp_id))
            .collect();
        println!("X3 rev_select={rev_select}: pasted_glues={}", pasted_glues.len());
        assert_eq!(
            pasted_glues.len(),
            1,
            "X3 DEFECT (rev_select={rev_select}): expected exactly 1 internal B'-C' glue on pasted pair, got {}",
            pasted_glues.len()
        );
        assert!(pasted_fps.contains(&pasted_glues[0].a.fp_id) && pasted_fps.contains(&pasted_glues[0].b.fp_id));

        // Move pasted B (via nudge on just pasted B), verify pasted C follows while originals do NOT!
        let pasted_b_pr = ed
            .project
            .floor(&f1_id)
            .unwrap()
            .rooms
            .iter()
            .find(|r| r.fp_id == pasted_fps[0])
            .unwrap()
            .id
            .clone();
        let orig_a_x = ed.project.footprint(&a_id).unwrap().geometry.bbox().x;
        let orig_b_x = ed.project.footprint(&b_id).unwrap().geometry.bbox().x;
        let pasted_c_x0 = ed.project.footprint(&pasted_fps[1]).unwrap().geometry.bbox().x;
        ed.select_presence(&pasted_b_pr, false);
        ed.nudge_selection(2.0, 0.0);
        assert!((ed.project.footprint(&pasted_fps[1]).unwrap().geometry.bbox().x - (pasted_c_x0 + 2.0)).abs() < 1e-6);
        assert!((ed.project.footprint(&a_id).unwrap().geometry.bbox().x - orig_a_x).abs() < 1e-6);
        assert!((ed.project.footprint(&b_id).unwrap().geometry.bbox().x - orig_b_x).abs() < 1e-6);
        ed.undo();

        // Delete original B everywhere -> pasted glue and original C-D must stay intact!
        ed.delete_room_everywhere(&b_id);
        let json = serde_json::to_string(&ed.project).unwrap();
        let reopened: Project = serde_json::from_str(&json).unwrap();
        reopened.validate().unwrap();
        indep_verify_all_glues(&reopened).unwrap();
        assert_eq!(reopened.glues.len(), 2, "X3 expected pasted B'-C' + original C-D surviving (2 glues), got {}", reopened.glues.len());
    }
}

#[test]
fn stress_run3_x5_rotated_recess_crossing_marquee_selection() {
    let (comb_pts, _, _, _) = build_comb_polygon(3);
    // Rotate about Q = (8.5, 1.5) with cos θ = 4/5, sin θ = 3/5
    let q = pt(8.5, 1.5);
    let (cos_t, sin_t) = (0.8f64, 0.6f64);
    let rot_pts: Vec<Vec2> = comb_pts
        .iter()
        .map(|&p| {
            let dx = p.x - q.x;
            let dy = p.y - q.y;
            pt(q.x + dx * cos_t - dy * sin_t, q.y + dx * sin_t + dy * cos_t)
        })
        .collect();

    let mut proj = Project::new_empty("X5");
    let (_, pr_id) = add_poly_room(&mut proj, 0, "RotComb", rot_pts, false, vec![VertexLock::Unlocked; comb_pts.len()]);
    let mut ed = EditorState::open(proj);
    ed.viewport_mut().zoom = 100.0;
    let settings = no_snap_settings();
    let vp = ed.viewport();

    // Helper: marquee from `start` to `end`
    let run_marquee = |ed: &mut EditorState, start: Vec2, end: Vec2| -> Vec<String> {
        ed.selection.clear();
        let (sx0, sy0) = vp.w2s(start);
        let (sx1, sy1) = vp.w2s(end);
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        ed.pointer_up();
        ed.selection.clone()
    };

    // Right-to-left (crossing): start at (+x, +y) corner -> drag to (-x, -y) corner
    let sel_small_cross = run_marquee(&mut ed, pt(q.x + 0.25, q.y + 0.25), pt(q.x - 0.25, q.y - 0.25));
    let sel_large_cross = run_marquee(&mut ed, pt(q.x + 0.40, q.y + 0.40), pt(q.x - 0.40, q.y - 0.40));
    // Left-to-right (window): must exclude at both sizes
    let sel_small_win = run_marquee(&mut ed, pt(q.x - 0.25, q.y - 0.25), pt(q.x + 0.25, q.y + 0.25));
    let sel_large_win = run_marquee(&mut ed, pt(q.x - 0.40, q.y - 0.40), pt(q.x + 0.40, q.y + 0.40));

    println!(
        "X5: small_cross={}, large_cross={}, small_win={}, large_win={}",
        sel_small_cross.len(),
        sel_large_cross.len(),
        sel_small_win.len(),
        sel_large_win.len()
    );
    assert!(sel_small_cross.is_empty(), "X5 DEFECT: 0.25m crossing box wholly inside recess falsely selected room!");
    assert_eq!(sel_large_cross, vec![pr_id], "X5 DEFECT: 0.40m crossing box intersecting teeth failed to select room!");
    assert!(sel_small_win.is_empty());
    assert!(sel_large_win.is_empty());
}

#[test]
fn stress_run3_x6_media_scale_calibration_around_shared_locked_room() {
    use base64::Engine;

    // Tiny valid 4x4 PNG
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 4, 4);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[180u8; 4 * 4 * 4]).unwrap();
    }
    let png_b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);

    let mut proj = Project::new_empty("X6");
    let f1_id = proj.floors[0].id.clone();
    let room_pts = pts_from(&[(0.0, 0.0), (4.0, 0.0), (4.0, 3.0), (0.0, 3.0)]);
    let (p_id, _) = add_poly_room(&mut proj, 0, "OverlayRoom", room_pts.clone(), true, vec![VertexLock::Unlocked; 4]);

    let mut ed = EditorState::open(proj);
    ed.add_floor();
    let f2_id = ed.active_floor_id.clone();
    ed.switch_floor(&f2_id);
    let f2_note = ed.add_text_annotation(pt(1.0, 1.0), "Floor2Note").unwrap();

    ed.switch_floor(&f1_id);
    ed.show_on_other_floors(&p_id, &[(f2_id.clone(), PresenceRole::Occupied)]);

    // Place 12 x 8 m image with min corner (-2, -1) => center (4, 3)
    ed.begin_media_placement("Plan".into(), png_b64, 4, 4);
    ed.commit_media_placement();
    let media_id = ed.project.floors[0].annotations[0].id.clone();
    if let AnnotationKind::Media { x, y, w, h, .. } = &mut ed.project.floors[0].annotations[0].kind {
        *x = -2.0;
        *y = -1.0;
        *w = 12.0;
        *h = 8.0;
    }

    let room_before = ed.project.footprint(&p_id).unwrap().clone();
    let f2_annots_before = ed.project.floor(&f2_id).unwrap().annotations.clone();
    let before_scale = ed.project.clone();
    ed.history.clear();

    // 1. Identical picks P=(0,0), P=(0,0) -> rejected cleanly, image untouched!
    ed.viewport_mut().zoom = 100.0;
    let settings = no_snap_settings();
    let vp = ed.viewport();
    ed.begin_media_scale(&media_id);
    let (px, py) = vp.w2s(pt(0.0, 0.0));
    ed.pointer_down(f64::from(px), f64::from(py), false, false, &settings);
    let dup_toast = ed.pointer_down(f64::from(px), f64::from(py), false, false, &settings);
    assert!(dup_toast.is_some());
    assert!(ed.apply_media_scale_distance(10.0).is_err());
    assert!(semantic_project_eq(&ed.project, &before_scale));

    // 2. Valid calibration: P=(0,0), Q=(3,4) (dist=5 m) -> enter 10 m (2x around P!)
    let (qx, qy) = vp.w2s(pt(3.0, 4.0));
    ed.pointer_down(f64::from(qx), f64::from(qy), false, false, &settings);
    ed.apply_media_scale_distance(10.0).expect("X6 scale calibration failed");

    let (mx, my, mw, mh) = match &ed.project.floors[0].annotations[0].kind {
        AnnotationKind::Media { x, y, w, h, .. } => (*x, *y, *w, *h),
        _ => unreachable!(),
    };
    println!("X6 scaled media: x={mx:.4}, y={my:.4}, w={mw:.4}, h={mh:.4}");
    assert!((mx - (-4.0)).abs() < 0.05 && (my - (-2.0)).abs() < 0.05, "X6 expected min corner (-4,-2), got ({mx},{my})");
    assert!((mw - 24.0).abs() < 0.05 && (mh - 16.0).abs() < 0.05, "X6 expected size 24x16, got {mw}x{mh}");
    assert_eq!(ed.project.footprint(&p_id).unwrap(), &room_before, "X6 must not touch room geometry or locks");
    assert_eq!(ed.project.floor(&f2_id).unwrap().annotations, f2_annots_before, "X6 must not touch Floor 2 annotations");
    let _ = f2_note;

    // Undo / Redo / JSON reopen / SVG export
    assert_eq!(ed.history.undo_len(), 1);
    assert!(ed.undo().is_some());
    assert!(semantic_project_eq(&ed.project, &before_scale));
    assert!(ed.redo().is_some());
    let json = serde_json::to_string(&ed.project).unwrap();
    let reopened: Project = serde_json::from_str(&json).unwrap();
    reopened.validate().unwrap();
    let svg = render_svg(&reopened, &f1_id, &AppSettings::default(), &ExportOptions::default()).unwrap();
    assert!(svg.contains("<image "));
}

// =============================================================================
// MULTIPLIERS: EQUIVALENT INPUTS & SEEDED RANDOMIZED FAMILIES
// =============================================================================

fn xform_345_and_million(p: Vec2) -> Vec2 {
    // R(x,y) = ((3x - 4y)/5, (4x + 3y)/5) + (1_000_000, -900_000)
    pt(
        (3.0 * p.x - 4.0 * p.y) * 0.2 + 1_000_000.0,
        (4.0 * p.x + 3.0 * p.y) * 0.2 - 900_000.0,
    )
}

fn xform_lock_345(lk: VertexLock) -> VertexLock {
    // 3-4-5 rotation angle = atan2(4, 3)
    let rot = 4.0f64.atan2(3.0);
    match lk {
        VertexLock::Fixed => VertexLock::Fixed,
        VertexLock::Unlocked => VertexLock::Unlocked,
        VertexLock::AxisX => VertexLock::AxisCustom { angle_rad: rot },
        VertexLock::AxisY => VertexLock::AxisCustom {
            angle_rad: rot + std::f64::consts::FRAC_PI_2,
        },
        VertexLock::AxisCustom { angle_rad } => VertexLock::AxisCustom {
            angle_rad: angle_rad + rot,
        },
    }
}

#[test]
fn stress_mult_frame_invariance_1m_utm_and_345_rotation() {
    // Test M1 (midpoint iso-area rail) and S4-AxisX and S5-delta0 after 3-4-5 rotation + (1e6, -9e5) translation!
    // 1. M1 transformed
    {
        let orig_local = pts_from(&[(0.0, 0.0), (4.0, 0.0), (6.0, 3.0), (-1.0, 5.0)]);
        let orig: Vec<Vec2> = orig_local.iter().copied().map(xform_345_and_million).collect();
        let locks = vec![
            VertexLock::Unlocked,
            VertexLock::Unlocked,
            VertexLock::Fixed,
            VertexLock::Fixed,
        ];
        let mut no_snap = architect_core::geometry::NoSnap;
        let res = ShapeGeometry::drag_handle_with_constraints(
            &ShapeGeometry::Poly { pts: orig.clone() },
            architect_core::geometry::HandleId::PolyMid(0),
            xform_345_and_million(pt(3.2, 0.35)),
            xform_345_and_million(pt(2.0, 0.0)),
            true,
            22.5,
            &mut no_snap,
            &locks,
            0,
            false,
        );
        println!("FRAME-1M M1: rejected={}, reason={:?}", res.rejected, res.reject_reason);
        assert!(!res.rejected, "FRAME-1M M1 DEFECT: {:?}", res.reject_reason);
        let cur = match res.geometry {
            ShapeGeometry::Poly { pts } => pts,
            _ => unreachable!(),
        };
        assert!(cur[0].dist(xform_345_and_million(pt(1.1, -0.2))) < 1e-4);
        assert!(cur[1].dist(xform_345_and_million(pt(5.1, -0.2))) < 1e-4);
        assert!((indep_signed_area(&cur).abs() - 22.5).abs() <= 5.0 * AREA_EPS);
    }

    // 2. S4 (AxisX -> rotated custom axis) at (1_000_000, -900_000)
    {
        let orig_local = pts_from(&[(0.0, 0.0), (8.0, 0.0), (8.0, 2.0), (6.0, 1.0), (0.0, 6.0)]);
        let orig: Vec<Vec2> = orig_local.iter().copied().map(xform_345_and_million).collect();
        let locks = vec![
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Fixed,
            xform_lock_345(VertexLock::AxisX),
            VertexLock::Fixed,
        ];
        let sol = solve_polygon_area_lock(&orig, &orig, &[false; 5], &locks, 18.0, MIN_POLY_AREA);
        println!("FRAME-1M S4-Axis: exact={}, err={:?}", sol.exact, sol.failure_reason);
        assert!(sol.exact, "FRAME-1M S4-Axis DEFECT: {:?}", sol.failure_reason);
        assert!(sol.pts[3].dist(xform_345_and_million(pt(3.0, 1.0))) < 1e-4);
        indep_check_polygon_solution(&orig, &orig, &sol.pts, &locks, &[false; 5], 18.0).unwrap();
    }

    // 3. G3 transformed via move_poly_walls_to_plane directly (subpixel precision, 1e6 offset!)
    {
        let orig_local = pts_from(&[(4.0, 0.0), (8.0, 0.0), (8.0, 4.0), (0.0, 4.0), (0.0, 0.0)]);
        let orig: Vec<Vec2> = orig_local.iter().copied().map(xform_345_and_million).collect();
        let locks: Vec<VertexLock> = [
            VertexLock::AxisY,
            VertexLock::AxisY,
            VertexLock::AxisY,
            VertexLock::Fixed,
            VertexLock::AxisY,
        ]
        .into_iter()
        .map(xform_lock_345)
        .collect();
        let res = architect_core::geometry::move_poly_walls_to_plane(
            &orig,
            &[4, 0],
            xform_345_and_million(pt(4.0, 1.0)),
            true,
            32.0,
            &locks,
            "G3_UTM",
        );
        println!("FRAME-1M G3: ok={}", res.is_ok());
        let geom = res.expect("FRAME-1M G3 DEFECT");
        let cur = match geom {
            ShapeGeometry::Poly { pts } => pts,
            _ => unreachable!(),
        };
        assert!(cur[0].dist(xform_345_and_million(pt(4.0, 1.0))) < 1e-4);
        assert!(cur[1].dist(xform_345_and_million(pt(8.0, 1.0))) < 1e-4);
        assert!(cur[2].dist(xform_345_and_million(pt(8.0, 6.0))) < 1e-4);
        assert!(cur[4].dist(xform_345_and_million(pt(0.0, 1.0))) < 1e-4);
        assert!((indep_signed_area(&cur).abs() - 32.0).abs() <= 5.0 * AREA_EPS);
    }

    // 4. G7 (k=19) rotated 3-4-5 + (1e6, -9e5) via move_poly_walls_to_plane
    {
        let k = 19.0;
        let orig_local = pts_from(&[(0.0, 0.0), (10.0, 0.0), (10.0, 3.0), (-k, 3.0)]);
        let orig: Vec<Vec2> = orig_local.iter().copied().map(xform_345_and_million).collect();
        let res = architect_core::geometry::move_poly_walls_to_plane(
            &orig,
            &[0],
            xform_345_and_million(pt(5.0, 1.0)),
            false,
            0.0,
            &[VertexLock::Unlocked; 4],
            "G7_UTM",
        )
        .expect("FRAME-1M G7 k=19 DEFECT");
        let cur = match res {
            ShapeGeometry::Poly { pts } => pts,
            _ => unreachable!(),
        };
        assert!(cur[0].dist(xform_345_and_million(pt(-k / 3.0, 1.0))) < 1e-4);
    }
}

struct XorShift64(u64);
impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }
    fn next_range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }
}

#[test]
fn stress_seeded_family1_feasible_sawteeth() {
    use std::time::Instant;

    let seeds = [7u64, 71, 701, 7001];
    let mut sawtooth_failures = Vec::new();
    for &n in &[2usize, 3, 5, 17, 65] {
        for &seed in &seeds {
            let mut rng = XorShift64(seed ^ ((n as u64) * 0x9E37_79B9));
            let mut pts = Vec::with_capacity(2 * n + 3);
            let mut locks = Vec::with_capacity(2 * n + 3);
            pts.push(pt(0.0, 0.0));
            locks.push(VertexLock::Fixed);
            pts.push(pt((2 * n) as f64, 0.0));
            locks.push(VertexLock::Fixed);
            pts.push(pt((2 * n) as f64, 2.0));
            locks.push(VertexLock::Fixed);
            let mut sum_h = 0.0;
            for i in (0..n).rev() {
                let h = rng.next_range(1.0, 5.0);
                sum_h += h;
                pts.push(pt((2 * i + 1) as f64, h));
                locks.push(VertexLock::AxisY);
                pts.push(pt((2 * i) as f64, 2.0));
                locks.push(VertexLock::Fixed);
            }
            let init_area = (2 * n) as f64 + sum_h;
            assert!((indep_signed_area(&pts).abs() - init_area).abs() < 1e-6);
            let target = (2 * n) as f64 + 0.75;
            let fm = vec![false; pts.len()];

            let t0 = Instant::now();
            let sol = solve_polygon_area_lock(&pts, &pts, &fm, &locks, target, MIN_POLY_AREA);
            let dt_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let t1 = Instant::now();
            let neg = solve_polygon_area_lock(&pts, &pts, &fm, &locks, (2 * n) as f64, MIN_POLY_AREA);
            let neg_ms = t1.elapsed().as_secs_f64() * 1000.0;

            assert!(!neg.exact, "Sawtooth n={n} seed={seed} negative control 2n must fail!");
            if !sol.exact {
                sawtooth_failures.push((n, seed, dt_ms, neg_ms, sol.failure_reason.clone()));
            } else {
                indep_check_polygon_solution(&pts, &pts, &sol.pts, &locks, &fm, target).unwrap();
            }
        }
    }
    assert!(
        sawtooth_failures.is_empty(),
        "SEEDED SAWTEETH FAILURES: {}/{} failed (first={:?})",
        sawtooth_failures.len(),
        5 * seeds.len(),
        sawtooth_failures.first()
    );
}

#[test]
fn stress_seeded_family2_and_3_known_legal_edits_and_hostile_glues() {
    let seeds = [7u64, 71, 701, 7001];

    // Family 2: Known legal edits (original axis vs relaxed Unlocked)
    let mut known_orig_fail = 0usize;
    let mut known_relaxed_fail = 0usize;
    for &seed in &seeds {
        let mut rng = XorShift64(seed * 1337 + 17);
        for trial in 0..25 {
            let mut base = Vec::with_capacity(6);
            for k in 0..6 {
                let ang = (k as f64) * std::f64::consts::TAU / 6.0;
                let rad = rng.next_range(3.0, 6.0);
                base.push(pt(rad * ang.cos(), rad * ang.sin()));
            }
            if indep_check_simple(&base, 0.2).is_err() {
                continue;
            }
            let move_idx = trial % 6;
            let axis_lk = match trial % 3 {
                0 => VertexLock::AxisX,
                1 => VertexLock::AxisY,
                _ => VertexLock::AxisCustom { angle_rad: rng.next_range(0.2, 2.8) },
            };
            let u = axis_lk.axis_unit().unwrap();
            let step = rng.next_range(-2.5, 2.5);
            if step.abs() < 0.2 {
                continue;
            }
            let mut witness = base.clone();
            witness[move_idx] = pt(base[move_idx].x + step * u.x, base[move_idx].y + step * u.y);
            let s0 = indep_signed_area(&base);
            let s1 = indep_signed_area(&witness);
            if s0 * s1 <= 0.0 || (s1.abs() - s0.abs()).abs() < 0.2 || indep_check_simple(&witness, 0.05).is_err() {
                continue;
            }
            let mut locks_orig = vec![VertexLock::Fixed; 6];
            locks_orig[move_idx] = axis_lk;
            let mut locks_relaxed = locks_orig.clone();
            locks_relaxed[move_idx] = VertexLock::Unlocked;

            let sol_orig = solve_polygon_area_lock(&base, &base, &[false; 6], &locks_orig, s1.abs(), MIN_POLY_AREA);
            let sol_rel = solve_polygon_area_lock(&base, &base, &[false; 6], &locks_relaxed, s1.abs(), MIN_POLY_AREA);
            if !sol_orig.exact {
                known_orig_fail += 1;
            } else {
                indep_check_polygon_solution(&base, &base, &sol_orig.pts, &locks_orig, &[false; 6], s1.abs()).unwrap();
            }
            if !sol_rel.exact {
                known_relaxed_fail += 1;
            } else {
                indep_check_polygon_solution(&base, &base, &sol_rel.pts, &locks_relaxed, &[false; 6], s1.abs()).unwrap();
            }
        }
    }
    assert_eq!(known_orig_fail, 0);
    assert_eq!(known_relaxed_fail, 0);

    // Family 3: Hostile glue graphs (randomized subsets + shuffled glue insertion orders on G2 n=7 comb)
    for &seed in &seeds {
        let mut rng = XorShift64(seed * 99991);
        let n_teeth = 7;
        let (pts, face_edges, k_idx, init_area) = build_comb_polygon(n_teeth);
        let h = (2 * n_teeth - 1) as f64;
        let mut chosen: Vec<usize> = (0..n_teeth).filter(|_| (rng.next_u64() & 1) == 1).collect();
        if chosen.is_empty() {
            chosen.push(0);
        }
        for i in (1..chosen.len()).rev() {
            let j = (rng.next_u64() as usize) % (i + 1);
            chosen.swap(i, j);
        }
        let mut locks = vec![VertexLock::Fixed; pts.len()];
        locks[k_idx] = VertexLock::AxisX;
        for &t in &chosen {
            let e = face_edges[t];
            locks[e] = VertexLock::AxisX;
            locks[(e + 1) % pts.len()] = VertexLock::AxisX;
        }
        let mut proj = Project::new_empty(format!("HostileComb_{seed}"));
        let (pid, _) = add_poly_room(&mut proj, 0, "Comb", pts.clone(), true, locks);
        let (hid, pr_h) = add_rect_room(&mut proj, 0, "Host", 10.0, 0.0, 14.0, h, false);
        let mut ed = EditorState::open(proj);
        for &t in &chosen {
            ed.glue_walls(
                WallRef { fp_id: pid.clone(), edge_index: face_edges[t] },
                WallRef { fp_id: hid.clone(), edge_index: 3 },
            ).unwrap();
        }
        ed.viewport_mut().zoom = 100.0;
        ed.select_presence(&pr_h, false);
        let settings = no_snap_settings();
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(pt(10.0, h * 0.5));
        let (sx1, sy1) = vp.w2s(pt(11.0, h * 0.5));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        assert!(ed.glue_drag_warning.is_none(), "HostileComb seed={seed} chosen={chosen:?} failed: {:?}", ed.glue_drag_warning);
        let cur = match &ed.project.footprint(&pid).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        let exp_kx = 2.0 * (chosen.len() as f64) / h;
        assert!((cur[k_idx].x - exp_kx).abs() < 0.02);
        for (ti, &e) in face_edges.iter().enumerate().take(n_teeth) {
            let exp_x = if chosen.contains(&ti) { 11.0 } else { 10.0 };
            assert!((cur[e].x - exp_x).abs() < 0.02);
        }
        assert!((indep_signed_area(&cur).abs() - init_area).abs() <= 5.0 * AREA_EPS);
        indep_verify_all_glues(&ed.project).unwrap();
        ed.pointer_up();
    }
}



