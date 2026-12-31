//! Architect.io core domain model, geometry engine, snapping, history, editor state, and storage.

pub mod color;
pub mod editor;
pub mod export;
pub mod geometry;
pub mod history;
pub mod model;
pub mod snap;
pub mod storage;
pub mod units;

#[cfg(test)]
mod tests {
    use crate::color::{
        contrast_against_ink, hsv_to_rgb, is_low_contrast_against_ink, normalize_hex, rgb_to_hsv,
    };
    use crate::editor::{EditorState, GeometryNumericEdit, LayerAction, Tool, Viewport};
    use crate::geometry::{HandleId, NoSnap, AREA_EPS, MIN_DIM};
    use crate::model::{
        demo_projects, AnnotationKind, AppSettings, ArrowEnd, BBox, Floor, Footprint, Presence,
        PresenceRole, Project, ShapeGeometry, ShapeKind, SymbolKind, Vec2,
    };
    use crate::snap::SnapContext;
    use crate::storage::LocalStore;
    use crate::units::{
        format_area, format_area_compact, format_length, format_length_compact, parse_area,
        parse_length, UnitSystem,
    };

    #[test]
    fn inv1_rect_area_lock_exact_and_min_clamp_drift() {
        let g0 = ShapeGeometry::Rect {
            x: 0.0,
            y: 0.0,
            w: 4.0,
            h: 3.0,
            rotation: 0.0,
        };
        let target = 12.0;
        let mut no_snap = NoSnap;

        // Drag right edge to x = 6.0 => w = 6.0, h compensates to 2.0 (exact area 12.0).
        let res = ShapeGeometry::drag_handle(
            &g0,
            HandleId::E,
            Vec2::new(6.0, 1.5),
            Vec2::new(4.0, 1.5),
            true,
            target,
            &mut no_snap,
        );
        assert!(!res.rejected);
        assert!(res.drift.is_none());
        assert!((res.geometry.area() - target).abs() < AREA_EPS);

        // Extreme drag to w = 30.0 => h would be 0.40 < MIN_DIM(0.50) => min-clamp wins, drift reported!
        let res_drift = ShapeGeometry::drag_handle(
            &g0,
            HandleId::E,
            Vec2::new(30.0, 1.5),
            Vec2::new(4.0, 1.5),
            true,
            target,
            &mut no_snap,
        );
        assert!(res_drift.drift.is_some());
        if let ShapeGeometry::Rect { w, h, .. } = res_drift.geometry {
            assert!((w - 30.0).abs() < 1e-9);
            assert!((h - MIN_DIM).abs() < 1e-9);
        } else {
            panic!("Expected rect");
        }
    }

    #[test]
    fn inv1_circle_radius_rejected_under_lock() {
        let g0 = ShapeGeometry::Circle {
            cx: 5.0,
            cy: 5.0,
            r: 2.0,
        };
        let mut no_snap = NoSnap;
        let res = ShapeGeometry::drag_handle(
            &g0,
            HandleId::Radius,
            Vec2::new(9.0, 5.0),
            Vec2::new(7.0, 5.0),
            true,
            g0.area(),
            &mut no_snap,
        );
        assert!(res.rejected);
        assert_eq!(res.geometry, g0);
    }

    #[test]
    fn inv1_triangle_vertex_uses_projected_gradient_solver_under_lock() {
        use crate::model::VertexLock;

        let g0 = ShapeGeometry::Tri {
            v: [
                Vec2::new(0.0, 0.0),
                Vec2::new(6.0, 0.0),
                Vec2::new(2.0, 4.0),
            ],
        };
        let target = g0.area(); // 12.0
        let mut no_snap = NoSnap;

        // 1. Unlocked v0, v1: dragged vertex v2 lands at requested point (5, 6) and solver adjusts v0, v1
        let res = ShapeGeometry::drag_handle_with_constraints(
            &g0,
            HandleId::Vertex(2),
            Vec2::new(5.0, 6.0),
            Vec2::new(2.0, 4.0),
            true,
            target,
            &mut no_snap,
            &[VertexLock::Unlocked, VertexLock::Unlocked, VertexLock::Unlocked],
            0,
            false,
        );
        assert!(!res.rejected);
        assert!(res.drift.is_none());
        assert!((res.geometry.area() - target).abs() < AREA_EPS);
        if let ShapeGeometry::Tri { v } = res.geometry {
            assert!(v[2].dist(Vec2::new(5.0, 6.0)) < 1e-9);
        }

        // 2. v0 Fixed, v1 X-axis lock: moving v2 to (2, 6) keeps v0 at (0,0) and shrinks v1 to (4, 0)!
        let res2 = ShapeGeometry::drag_handle_with_constraints(
            &g0,
            HandleId::Vertex(2),
            Vec2::new(2.0, 6.0),
            Vec2::new(2.0, 4.0),
            true,
            target,
            &mut no_snap,
            &[VertexLock::Fixed, VertexLock::AxisX, VertexLock::Unlocked],
            0,
            false,
        );
        assert!(!res2.rejected);
        assert!((res2.geometry.area() - target).abs() < AREA_EPS);
        if let ShapeGeometry::Tri { v } = res2.geometry {
            assert!(v[0].dist(Vec2::new(0.0, 0.0)) < 1e-9);
            assert!((v[1].x - 4.0).abs() < 1e-6 && v[1].y.abs() < 1e-9);
            assert!(v[2].dist(Vec2::new(2.0, 6.0)) < 1e-9);
        }
    }

    #[test]
    fn l_shape_area_lock_notch_hit_test_and_uniform_scaling() {
        let g0 = ShapeGeometry::L {
            x: 0.0,
            y: 0.0,
            w: 6.0,
            h: 4.0,
            leg_w: 2.0,
            leg_h: 2.0,
            rotation: 0.0,
        };
        // Area = 6*4 - 4*2 = 16.0
        assert!((g0.area() - 16.0).abs() < 1e-9);

        // Hit test inside left arm & bottom arm succeeds; inside upper-right notch FAILS!
        assert!(g0.hit_test(Vec2::new(1.0, 1.0), 0.01));
        assert!(g0.hit_test(Vec2::new(5.0, 3.0), 0.01));
        assert!(!g0.hit_test(Vec2::new(4.5, 0.8), 0.01));

        // Locked E-handle drag keeps area exact
        let mut no_snap = NoSnap;
        let res = ShapeGeometry::drag_handle(
            &g0,
            HandleId::E,
            Vec2::new(7.0, 3.0),
            Vec2::new(6.0, 3.0),
            true,
            16.0,
            &mut no_snap,
        );
        assert!(res.drift.is_none());
        assert!((res.geometry.area() - 16.0).abs() < AREA_EPS);

        // Scale to new area preserves proportions and exactness
        let (scaled, exact) = g0.scale_to_area(36.0);
        assert!(exact);
        assert!((scaled.area() - 36.0).abs() < AREA_EPS);

        // Shrinking below MIN_DIM caps cleanly and reports non-exact
        let (shrunk, exact_small) = g0.scale_to_area(0.5);
        assert!(!exact_small);
        assert!(shrunk.is_valid());
    }

    #[test]
    fn inv2_snap_then_invert_never_snaps_compensator() {
        let mut proj = Project::new_empty("SnapTest");
        let fp_a = Footprint::new(
            "A",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 3.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let fp_b = Footprint::new(
            "B",
            ShapeGeometry::Rect {
                x: 5.0,
                y: 0.0,
                w: 2.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        proj.floors[0].rooms.push(Presence::new(&fp_a.id, PresenceRole::Occupied));
        proj.floors[0].rooms.push(Presence::new(&fp_b.id, PresenceRole::Occupied));
        let a_id = fp_a.id.clone();
        proj.footprints.push(fp_a);
        proj.footprints.push(fp_b);

        // Drag right edge of A near x=5.0 (aligns to B.x = 5.0), locked at 9.0 m² -> h = 9/5 = 1.80 exactly!
        let mut snap = SnapContext::build(&proj, &proj.floors[0].id, &[a_id], true, true, 0.5, 40.0);
        let res = ShapeGeometry::drag_handle(
            &proj.footprints[0].geometry,
            HandleId::E,
            Vec2::new(4.92, 1.5),
            Vec2::new(3.0, 1.5),
            true,
            9.0,
            &mut snap,
        );
        assert!(res.drift.is_none());
        if let ShapeGeometry::Rect { w, h, .. } = res.geometry {
            assert!((w - 5.0).abs() < 1e-9);
            assert!((h - 1.8).abs() < 1e-9);
            assert!((w * h - 9.0).abs() < AREA_EPS);
        } else {
            panic!("Expected rect");
        }
    }

    #[test]
    fn inv7_units_round_trip_and_ft_in_parsing() {
        let m = parse_length("12' 6\"", UnitSystem::FeetInches).unwrap();
        assert!((m - 3.81).abs() < 1e-6);

        let m_frac = parse_length("10'-3 1/2\"", UnitSystem::FeetInches).unwrap();
        assert!((m_frac - (10.0 * 0.3048 + 3.5 * 0.0254)).abs() < 1e-6);

        let cm = parse_length("250", UnitSystem::Centimeters).unwrap();
        assert!((cm - 2.5).abs() < 1e-9);

        let area_ft = parse_area("107.639104", UnitSystem::FeetInches).unwrap();
        assert!((area_ft - 10.0).abs() < 1e-4);

        assert_eq!(format_length(6.4, UnitSystem::Meters), "6.40 m");
        assert_eq!(format_area(10.0, UnitSystem::Centimeters), "10.00 m²");

        // Compact canvas & export formatting omits the space between number and unit
        assert_eq!(format_length_compact(3.8, UnitSystem::Meters), "3.80m");
        assert_eq!(format_length_compact(3.8, UnitSystem::Centimeters), "380cm");
        assert_eq!(format_length_compact(3.8, UnitSystem::Millimeters), "3800mm");
        assert_eq!(format_area_compact(11.34, UnitSystem::Meters), "11.34m²");
        assert_eq!(format_area_compact(10.0, UnitSystem::Centimeters), "10.00m²");
        assert!(format_area_compact(10.0, UnitSystem::FeetInches).ends_with("ft²"));
        assert!(!format_area_compact(10.0, UnitSystem::FeetInches).contains(' '));

        let circle = ShapeGeometry::Circle {
            cx: 0.0,
            cy: 0.0,
            r: 1.9,
        };
        assert_eq!(circle.dims_readout_compact(UnitSystem::Meters), "Ø 3.80m");
        assert_eq!(circle.dims_readout(UnitSystem::Meters), "Ø 3.80 m");

        // L-rooms omit the "(L)" suffix in both UI and canvas/export readouts
        let l_shape = ShapeGeometry::L {
            x: 0.0,
            y: 0.0,
            w: 5.0,
            h: 4.0,
            leg_w: 2.0,
            leg_h: 2.0,
            rotation: 0.0,
        };
        assert_eq!(l_shape.dims_readout(UnitSystem::Meters), "5.00 m × 4.00 m");
        assert_eq!(
            l_shape.dims_readout_compact(UnitSystem::Meters),
            "5.00m × 4.00m"
        );
    }

    #[test]
    fn multifloor_option_b_hard_sync_dedup_and_orphan_guard() {
        let mut proj = Project::new_empty("Multi");
        let f2 = Floor::new("First floor");
        let f2_id = f2.id.clone();
        proj.floors.push(f2);

        let fp = Footprint::new(
            "Atrium",
            ShapeGeometry::Rect {
                x: 1.0,
                y: 1.0,
                w: 5.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let fp_id = fp.id.clone();
        let pr1 = Presence::new(&fp_id, PresenceRole::Occupied);
        let pr1_id = pr1.id.clone();
        proj.footprints.push(fp);
        proj.floors[0].rooms.push(pr1);

        let mut ed = EditorState::open(proj);
        ed.select_presence(&pr1_id, false);

        // Repeated show_on_other_floors with duplicate floor IDs adds strictly ONCE.
        let toast = ed.show_on_other_floors(
            &fp_id,
            &[
                (f2_id.clone(), PresenceRole::OpenToBelow),
                (f2_id.clone(), PresenceRole::Occupied),
            ],
        );
        assert!(toast.is_some());
        assert_eq!(ed.project.floor(&f2_id).unwrap().rooms.len(), 1);
        assert!(ed.project.validate().is_ok());

        // Second call is a strict no-op (no duplicate presence, no undo step added).
        let undo_before = ed.history.undo_len();
        assert!(ed
            .show_on_other_floors(&fp_id, &[(f2_id.clone(), PresenceRole::Occupied)])
            .is_none());
        assert_eq!(ed.history.undo_len(), undo_before);

        // Accounting: Floor 2 opening contributes 0 occupied area!
        let f1_stats = ed.project.floor_stats(&ed.project.floors[0].id);
        let f2_stats = ed.project.floor_stats(&f2_id);
        assert_eq!(f1_stats.occupied_count, 1);
        assert!((f1_stats.occupied_area - 20.0).abs() < 1e-9);
        assert_eq!(f2_stats.occupied_count, 0);
        assert!((f2_stats.occupied_area - 0.0).abs() < 1e-9);
        assert_eq!(f2_stats.opening_count, 1);

        // Orphan guard detects removing last occupied presence while opening exists.
        assert!(ed.removing_from_current_floor_orphans_openings(&fp_id));

        // Hard sync: edit width on floor 1 updates footprint seen on floor 2 immediately.
        ed.apply_geometry_numeric(&fp_id, GeometryNumericEdit::RectW(7.0))
            .unwrap();
        assert!((ed.project.footprint(&fp_id).unwrap().geometry.area() - 28.0).abs() < 1e-9);
    }

    #[test]
    fn floor_aware_undo_redo_and_layer_ordering() {
        let mut proj = Project::new_empty("Layers");
        let a = Footprint::new("A", ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 3.0, h: 3.0, rotation: 0.0 });
        let b = Footprint::new("B", ShapeGeometry::Rect { x: 1.0, y: 1.0, w: 3.0, h: 3.0, rotation: 0.0 });
        let pa = Presence::new(&a.id, PresenceRole::Occupied);
        let pb = Presence::new(&b.id, PresenceRole::Occupied);
        let pa_id = pa.id.clone();
        let pb_id = pb.id.clone();
        proj.footprints.push(a);
        proj.footprints.push(b);
        proj.floors[0].rooms = vec![pa, pb];
        let f1_id = proj.floors[0].id.clone();

        let mut ed = EditorState::open(proj);
        ed.select_presence(&pa_id, false);
        assert!(ed.reorder_selection(LayerAction::BringToFront));
        assert_eq!(ed.active_floor().unwrap().rooms[1].id, pa_id);
        assert_eq!(ed.active_floor().unwrap().rooms[0].id, pb_id);

        // Add floor 2, switch back to floor 1, undo floor creation -> stays/navigates cleanly.
        ed.add_floor();
        let f2_id = ed.active_floor_id.clone();
        assert_ne!(f1_id, f2_id);

        // Undo adding floor 2 returns to floor 1!
        ed.undo();
        assert_eq!(ed.active_floor_id, f1_id);
        assert_eq!(ed.project.floors.len(), 1);

        // Redo re-creates floor 2 and navigates to it!
        ed.redo();
        assert_eq!(ed.active_floor_id, f2_id);
        assert_eq!(ed.project.floors.len(), 2);
    }

    #[test]
    fn demo_projects_validate_and_storage_round_trips() {
        let demos = demo_projects();
        assert_eq!(demos.len(), 3);
        for p in &demos {
            assert!(p.validate().is_ok(), "Demo '{}' failed validation", p.name);
        }

        let tmp_dir = std::env::temp_dir().join(format!(
            "architect_io_test_{}",
            crate::model::now_ms()
        ));
        let store = LocalStore::with_root(&tmp_dir);
        let (loaded, settings, warnings) = store.load_or_seed();
        assert!(warnings.is_empty());
        assert_eq!(loaded.len(), 3);
        assert_eq!(settings.unit, UnitSystem::Meters);

        let custom_settings = AppSettings {
            unit: UnitSystem::FeetInches,
            grid_step_m: 0.75,
            ..AppSettings::default()
        };
        store.save_settings(&custom_settings).unwrap();

        let (_, reloaded_settings, _) = store.load_or_seed();
        assert_eq!(reloaded_settings.unit, UnitSystem::FeetInches);
        assert!((reloaded_settings.grid_step_m - 0.75).abs() < 1e-9);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn color_normalization_hsv_and_wcag_contrast() {
        assert_eq!(normalize_hex("#abc"), Some("#AABBCC".into()));
        assert_eq!(normalize_hex("1b2530"), Some("#1B2530".into()));
        assert_eq!(normalize_hex("zzzzzz"), None);

        let (h, s, v) = rgb_to_hsv(201, 214, 191);
        let (r, g, b) = hsv_to_rgb(h, s, v);
        assert!((i16::from(r) - 201).abs() <= 1);
        assert!((i16::from(g) - 214).abs() <= 1);
        assert!((i16::from(b) - 191).abs() <= 1);

        // Paper & pastels pass >= 3:1 against ink; very dark colour triggers warning.
        assert!(contrast_against_ink("#F7F6F1") > 12.0);
        assert!(!is_low_contrast_against_ink("#C9D6BF"));
        assert!(is_low_contrast_against_ink("#1F2A36"));
    }

    #[test]
    fn circle_draws_center_out_and_fit_caps_at_100_percent() {
        let draft = ShapeGeometry::draft_from_drag(
            ShapeKind::Circle,
            Vec2::new(4.0, 4.0),
            Vec2::new(7.0, 4.0),
        );
        assert_eq!(
            draft,
            ShapeGeometry::Circle {
                cx: 4.0,
                cy: 4.0,
                r: 3.0
            }
        );

        let mut vp = Viewport::default();
        // Tiny room on huge canvas must NOT zoom past 100%!
        vp.fit_bounds(
            Some(crate::model::BBox {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            }),
            1600.0,
            900.0,
        );
        assert!(vp.zoom_pct() <= 100.0001);

        // Empty floor snaps to 100%.
        vp.fit_bounds(None, 1000.0, 700.0);
        assert!((vp.zoom_pct() - 100.0).abs() < 1e-6);

        // Verify Tool default.
        assert_eq!(Tool::default(), Tool::Select);
    }

    #[test]
    fn multiselect_bulk_move_escape_bail_and_category_delete_fallback() {
        let mut proj = Project::new_empty("BulkTest");
        let cat_id = proj.categories[0].id.clone();
        let mut a = Footprint::new("A", ShapeGeometry::Rect { x: 1.0, y: 1.0, w: 3.0, h: 2.0, rotation: 0.0 });
        a.category_id = Some(cat_id.clone());
        let mut b = Footprint::new("B", ShapeGeometry::Rect { x: 6.0, y: 1.0, w: 2.0, h: 2.0, rotation: 0.0 });
        b.category_id = Some(cat_id.clone());
        let a_id = a.id.clone();
        let b_id = b.id.clone();
        let pa = Presence::new(&a_id, PresenceRole::Occupied);
        let pb = Presence::new(&b_id, PresenceRole::Occupied);
        let pa_id = pa.id.clone();
        let pb_id = pb.id.clone();
        proj.footprints.push(a);
        proj.footprints.push(b);
        proj.floors[0].rooms = vec![pa, pb];

        let settings = AppSettings {
            snap: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;

        // Ctrl+click selects both rooms; bulk fill applies in 1 undo step.
        ed.select_presence(&pa_id, false);
        ed.select_presence(&pb_id, true);
        assert_eq!(ed.selection.len(), 2);

        ed.apply_fill_to_selection(Some("#C9D6BF"));
        assert_eq!(ed.project.footprint(&a_id).unwrap().fill.as_deref(), Some("#C9D6BF"));
        assert_eq!(ed.project.footprint(&b_id).unwrap().fill.as_deref(), Some("#C9D6BF"));
        assert_eq!(ed.history.undo_len(), 1);

        // Start dragging A (both A and B move together), then press Escape -> restores exact pre-drag!
        let pre_a = ed.project.footprint(&a_id).unwrap().geometry.clone();
        let pre_b = ed.project.footprint(&b_id).unwrap().geometry.clone();
        ed.pointer_down(80.0, 80.0, false, false, &settings); // world (2.0, 2.0) inside A
        ed.pointer_move(160.0, 120.0, &settings); // world (4.0, 3.0) -> moved by (+2, +1)
        assert_ne!(ed.project.footprint(&a_id).unwrap().geometry, pre_a);
        assert_ne!(ed.project.footprint(&b_id).unwrap().geometry, pre_b);
        assert!(ed.cancel_gesture());
        assert_eq!(ed.project.footprint(&a_id).unwrap().geometry, pre_a);
        assert_eq!(ed.project.footprint(&b_id).unwrap().geometry, pre_b);
        assert_eq!(ed.history.undo_len(), 1); // Zero history pollution!

        // Deleting a category resets rooms on it to uncategorized (rooms never deleted).
        ed.delete_category(&cat_id);
        assert_eq!(ed.project.footprint(&a_id).unwrap().category_id, None);
        assert_eq!(ed.project.footprint(&b_id).unwrap().category_id, None);
        assert_eq!(ed.project.footprints.len(), 2);
    }

    #[test]
    fn corrupt_and_unknown_schema_files_are_rejected_without_overwriting() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "architect_io_corrupt_{}",
            crate::model::now_ms()
        ));
        let store = LocalStore::with_root(&tmp_dir);
        let (initial, _, _) = store.load_or_seed();
        assert_eq!(initial.len(), 3);

        // Drop a corrupt JSON file and a future-schema file into projects dir.
        let bad_json = tmp_dir.join("projects").join("broken.arch.json");
        let future_json = tmp_dir.join("projects").join("future.arch.json");
        std::fs::write(&bad_json, "{ not valid json").unwrap();
        std::fs::write(
            &future_json,
            r#"{"format":"architect.io/project","schema_version":99,"project":{}}"#,
        )
        .unwrap();

        let (reloaded, _, warnings) = store.load_or_seed();
        assert_eq!(reloaded.len(), 3);
        assert!(warnings.len() >= 2);
        // Untouched on disk!
        assert!(bad_json.exists());
        assert!(future_json.exists());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn export_svg_png_and_multipage_vector_pdf_succeed() {
        use crate::export::{
            export_separate_files_to_dir, render_pdf, render_png, render_svg, ExportFormat,
            ExportOptions, ExportScope, PngScale,
        };

        let demos = demo_projects();
        let hillside = &demos[0];
        let ground_id = &hillside.floors[0].id;
        let settings = AppSettings::default();

        // 1. Clean single-floor SVG export (area-lock badges OFF by default!)
        let svg_opts = ExportOptions {
            format: ExportFormat::Svg,
            scope: ExportScope::CurrentFloor,
            include_grid: true,
            include_title_block: true,
            include_trace_below: false,
            include_lock_badges: false,
            include_annotations: true,
            png_scale: PngScale::X1,
            ..ExportOptions::default()
        };
        let svg = render_svg(hillside, ground_id, &settings, &svg_opts).unwrap();
        assert!(svg.starts_with("<?xml"));
        assert!(svg.contains("<svg "));
        assert!(svg.contains("Hillside Residence"));
        assert!(svg.contains("Living room"));
        assert!(!svg.contains("LOCK 12.90"));

        // Opt-in locked-area highlighting bolds the area in green (#2F6B4F) with NO floating LOCK box!
        let svg_with_locks = render_svg(
            hillside,
            ground_id,
            &settings,
            &ExportOptions {
                include_lock_badges: true,
                ..svg_opts.clone()
            },
        )
        .unwrap();
        assert!(!svg_with_locks.contains("LOCK 12.90"));
        assert!(svg_with_locks.contains(r##"font-weight="700" fill="#2F6B4F">12.90m²<"##));
        assert!(!svg.contains("(L)"), "L-room labels must not include (L)");

        // 2. Combined multi-floor SVG & High-DPI PNG board (all 3 floors on one scaled board!)
        let combined_svg_opts = ExportOptions {
            format: ExportFormat::Svg,
            scope: ExportScope::AllFloorsCombined,
            ..svg_opts.clone()
        };
        let combined_svg = render_svg(hillside, ground_id, &settings, &combined_svg_opts).unwrap();
        assert!(combined_svg.contains("Ground floor"));
        assert!(combined_svg.contains("First floor"));
        assert!(combined_svg.contains("Roof terrace"));
        assert!(combined_svg.contains("Living room (opening)"));
        assert!(!combined_svg.contains("LOCK 12.90"));

        let combined_png_opts = ExportOptions {
            format: ExportFormat::Png,
            scope: ExportScope::AllFloorsCombined,
            png_scale: PngScale::X2,
            ..svg_opts.clone()
        };
        let combined_png = render_png(hillside, ground_id, &settings, &combined_png_opts).unwrap();
        assert!(combined_png.len() > 5_000);
        assert_eq!(&combined_png[..8], b"\x89PNG\r\n\x1a\n");

        // 3. Single-floor clean 2x PNG
        let single_png = render_png(
            hillside,
            ground_id,
            &settings,
            &ExportOptions {
                format: ExportFormat::Png,
                png_scale: PngScale::X2,
                ..svg_opts.clone()
            },
        )
        .unwrap();
        assert_eq!(&single_png[..8], b"\x89PNG\r\n\x1a\n");

        // 4. Multi-page Vector PDF export (all 3 floors, clean by default)
        let pdf_opts = ExportOptions {
            format: ExportFormat::Pdf,
            scope: ExportScope::AllFloorsCombined,
            ..svg_opts.clone()
        };
        let pdf = render_pdf(hillside, ground_id, &settings, &pdf_opts).unwrap();
        let pdf_text = String::from_utf8_lossy(&pdf);
        assert!(pdf.starts_with(b"%PDF-1.4\n"));
        assert!(pdf_text.contains("/Count 3"));
        assert!(pdf_text.contains("Hillside Residence"));
        assert!(pdf_text.contains(r"Living room \(opening\)"));
        assert!(!pdf_text.contains("LOCK 12.90"));
        assert!(pdf_text.contains("xref"));
        assert!(pdf_text.ends_with("%%EOF\n"));

        // 5. Batch separate-files export to a folder
        let batch_dir = std::env::temp_dir().join(format!(
            "architect_io_batch_{}",
            crate::model::now_ms()
        ));
        let files = export_separate_files_to_dir(
            &batch_dir,
            hillside,
            &settings,
            &ExportOptions {
                format: ExportFormat::Svg,
                scope: ExportScope::AllFloorsSeparate,
                ..svg_opts
            },
        )
        .unwrap();
        assert_eq!(files.len(), 3);
        for f in &files {
            assert!(f.exists());
        }
        let _ = std::fs::remove_dir_all(&batch_dir);

        if let Some(dump_dir) = std::env::var_os("ARCHITECT_DUMP_EXPORTS_DIR") {
            let dir = std::path::PathBuf::from(dump_dir);
            let _ = std::fs::create_dir_all(&dir);
            std::fs::write(dir.join("hillside_ground.svg"), svg.as_bytes()).unwrap();
            std::fs::write(dir.join("hillside_ground_2x.png"), &single_png).unwrap();
            std::fs::write(dir.join("hillside_all_floors_combined.svg"), combined_svg.as_bytes()).unwrap();
            std::fs::write(dir.join("hillside_all_floors_combined.png"), &combined_png).unwrap();
            std::fs::write(dir.join("hillside_all_floors.pdf"), &pdf).unwrap();
        }
    }

    #[test]
    fn l_shape_notch_exact_rect_collision_does_not_displace_labels() {
        // L-shape at [0..6, 0..4]: left arm [0..2, 0..4], bottom arm [0..6, 2..4],
        // empty notch is [2..6, 0..2].
        let l_geom = ShapeGeometry::L {
            x: 0.0,
            y: 0.0,
            w: 6.0,
            h: 4.0,
            leg_w: 2.0,
            leg_h: 2.0,
            rotation: 0.0,
        };
        // A room label sitting cleanly inside the L-shape's empty notch must NOT collide!
        let notch_label = BBox {
            x: 2.8,
            y: 0.4,
            w: 2.2,
            h: 1.0,
        };
        assert!(!l_geom.intersects_rect_exact(notch_label));

        // A label touching the left arm or bottom arm MUST collide!
        let left_arm_label = BBox {
            x: 0.5,
            y: 0.5,
            w: 1.0,
            h: 1.0,
        };
        let bottom_arm_label = BBox {
            x: 3.5,
            y: 2.5,
            w: 1.5,
            h: 0.8,
        };
        assert!(l_geom.intersects_rect_exact(left_arm_label));
        assert!(l_geom.intersects_rect_exact(bottom_arm_label));
    }

    #[test]
    fn room_rotation_handle_45_degree_snap_and_rotated_area_lock() {
        let mut proj = Project::new_empty("RotateTest");
        let mut fp = Footprint::new(
            "Hall",
            ShapeGeometry::Rect {
                x: 2.0,
                y: 2.0,
                w: 4.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        fp.area_lock = true;
        fp.area_target = Some(8.0);
        let fp_id = fp.id.clone();
        let pr = Presence::new(&fp_id, PresenceRole::Occupied);
        let pr_id = pr.id.clone();
        proj.footprints.push(fp);
        proj.floors[0].rooms.push(pr);

        let settings = AppSettings {
            snap: true,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;
        ed.select_presence(&pr_id, false);

        // Rotation handle is present on Rect!
        let rot_handle = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Rotate)
            .expect("Expected rotation handle on selected rect");
        let (hx, hy) = ed.viewport().w2s(rot_handle.pos);

        // Drag rotation handle ~42° clockwise -> magnetically snaps to exact 45°!
        let pivot = ed.project.footprint(&fp_id).unwrap().geometry.rotation_pivot();
        let angle_42 = (-90.0_f64 + 42.0).to_radians();
        let target_world = Vec2::new(
            pivot.x + 2.0 * angle_42.cos(),
            pivot.y + 2.0 * angle_42.sin(),
        );
        let (tx, ty) = ed.viewport().w2s(target_world);

        ed.pointer_down(f64::from(hx), f64::from(hy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.pointer_up();

        let rot_after = ed.project.footprint(&fp_id).unwrap().geometry.rotation();
        assert!(
            (rot_after.to_degrees() - 45.0).abs() < 1e-6,
            "Expected magnetic 45° snap, got {}°",
            rot_after.to_degrees()
        );
        // Area remains exact 8.0 after rotation!
        assert!((ed.project.footprint(&fp_id).unwrap().geometry.area() - 8.0).abs() < AREA_EPS);

        // Resizing E handle on a 45°-rotated locked rectangle preserves exact 8.0 m² area!
        let g_rot = ed.project.footprint(&fp_id).unwrap().geometry.clone();
        let e_handle = g_rot
            .handles(true, 40.0, false)
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let mut no_snap = NoSnap;
        let drag_out = Vec2::new(e_handle.pos.x + 1.0, e_handle.pos.y + 1.0);
        let res = ShapeGeometry::drag_handle(
            &g_rot,
            HandleId::E,
            drag_out,
            e_handle.pos,
            true,
            8.0,
            &mut no_snap,
        );
        assert!(res.drift.is_none());
        assert!((res.geometry.area() - 8.0).abs() < AREA_EPS);
        assert!((res.geometry.rotation().to_degrees() - 45.0).abs() < 1e-6);

        // Alt bypass allows non-45° free angle (e.g. 22°), and Undo reverts rotation cleanly.
        ed.undo();
        assert!(ed.project.footprint(&fp_id).unwrap().geometry.rotation().abs() < 1e-9);
    }

    #[test]
    fn free_draw_boundary_sketch_auto_close_non_overlap_snap_and_ctrl_z() {
        let mut proj = Project::new_empty("FreeDrawTest");
        // Existing reference room at x=10..12, y=1..4 to verify distant alignment snapping
        let ref_fp = Footprint::new(
            "Ref",
            ShapeGeometry::Rect {
                x: 10.0,
                y: 1.0,
                w: 2.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let ref_pr = Presence::new(&ref_fp.id, PresenceRole::Occupied);
        proj.footprints.push(ref_fp);
        proj.floors[0].rooms.push(ref_pr);

        let settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;
        ed.set_tool(Tool::FreeDraw);

        let click = |ed: &mut EditorState, wx: f64, wy: f64| {
            let (sx, sy) = ed.viewport().w2s(Vec2::new(wx, wy));
            ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings)
        };

        // 1. Place 3 corners: (1,1) -> (5,1) -> (5,4)
        // Notice y=1.08 snaps magnetically to y=1.0 (distant alignment to Ref room at x=10, y=1!)
        click(&mut ed, 1.0, 1.08);
        click(&mut ed, 5.0, 1.05);
        click(&mut ed, 5.0, 4.0);
        assert_eq!(ed.free_draw_draft.as_ref().unwrap().pts.len(), 3);
        assert!((ed.free_draw_draft.as_ref().unwrap().pts[0].y - 1.0).abs() < 1e-6);

        // 2. Try clicking a crossing line across (1,1)-(5,1) to (3, 0) -> MUST BE REJECTED!
        let err_toast = click(&mut ed, 3.0, 0.0);
        assert!(err_toast.is_some());
        assert_eq!(ed.free_draw_draft.as_ref().unwrap().pts.len(), 3);

        // 3. Place 4th corner at (1,4), then press Ctrl+Z -> pops last vertex back to 3!
        click(&mut ed, 1.0, 4.0);
        assert_eq!(ed.free_draw_draft.as_ref().unwrap().pts.len(), 4);
        ed.undo();
        assert_eq!(ed.free_draw_draft.as_ref().unwrap().pts.len(), 3);

        // 4. Re-place 4th corner at (1, 4.0) and click back on start (1, 1) -> AUTO-CLOSES into a room!
        click(&mut ed, 1.0, 4.0);
        let closed = click(&mut ed, 1.02, 1.02);
        assert!(closed.is_some());
        assert!(ed.free_draw_draft.is_none());
        assert_eq!(ed.project.footprints.len(), 2);
        assert_eq!(ed.tool, Tool::Select);

        let poly_fp = ed.anchor_footprint().unwrap().clone();
        assert!(matches!(poly_fp.geometry, ShapeGeometry::Poly { .. }));
        assert!((poly_fp.geometry.area() - 12.0).abs() < 1e-6);

        // 5. Area lock IS supported on free-draw rooms, while dims readout omits point count & perimeter!
        assert!(poly_fp.geometry.supports_area_lock());
        let poly_dims = poly_fp.geometry.dims_readout(UnitSystem::Meters);
        assert!(
            poly_dims.is_empty(),
            "Free-draw room label should omit point count and perimeter, got: {poly_dims}"
        );
        ed.toggle_area_lock(&poly_fp.id, true);
        assert!(ed.project.footprint(&poly_fp.id).unwrap().area_lock);
        ed.toggle_area_lock(&poly_fp.id, false);
        assert!(!ed.project.footprint(&poly_fp.id).unwrap().area_lock);

        // 6. Starting another unclosed sketch and cancelling (Esc) deletes it cleanly with zero room added!
        ed.set_tool(Tool::FreeDraw);
        click(&mut ed, 0.0, 6.0);
        click(&mut ed, 2.0, 6.0);
        assert!(ed.cancel_free_draw());
        assert!(ed.free_draw_draft.is_none());
        assert_eq!(ed.project.footprints.len(), 2);
    }

    #[test]
    fn free_draw_vertex_edit_drag_insert_remove_snap_and_ctrl_z() {
        let mut proj = Project::new_empty("VertexEditTest");
        let poly = Footprint::new(
            "Custom",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(1.0, 1.0),
                    Vec2::new(5.0, 1.0),
                    Vec2::new(5.0, 4.0),
                    Vec2::new(1.0, 4.0),
                ],
            },
        );
        let fp_id = poly.id.clone();
        let pr = Presence::new(&fp_id, PresenceRole::Occupied);
        proj.footprints.push(poly);
        proj.floors[0].rooms.push(pr);

        let settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;

        assert!(ed.enter_poly_vertex_edit(&fp_id));
        assert!(ed.is_editing_poly(&fp_id));

        // 1. Insert a vertex on top edge (between 0 and 1 at x=3, y=1)
        ed.insert_poly_vertex(&fp_id, 0, Vec2::new(3.0, 1.0))
            .unwrap();
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&fp_id).unwrap().geometry {
            assert_eq!(pts.len(), 5);
        }

        // Ctrl+Z undoes the added vertex AND keeps vertex-edit mode active!
        ed.undo();
        assert!(ed.is_editing_poly(&fp_id));
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&fp_id).unwrap().geometry {
            assert_eq!(pts.len(), 4);
        }

        // Redo restores the 5th vertex
        ed.redo();
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&fp_id).unwrap().geometry {
            assert_eq!(pts.len(), 5);
        }

        // 2. Remove vertex 1 -> drops to 4 vertices; Ctrl+Z brings it right back!
        ed.remove_poly_vertex(&fp_id, 1).unwrap();
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&fp_id).unwrap().geometry {
            assert_eq!(pts.len(), 4);
        }
        ed.undo();
        assert!(ed.is_editing_poly(&fp_id));
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&fp_id).unwrap().geometry {
            assert_eq!(pts.len(), 5);
        }

        // 3. Drag vertex 1 down across bottom edge (y=6.0) -> self-intersection REJECTED!
        let (v1x, v1y) = ed.viewport().w2s(Vec2::new(3.0, 1.0));
        let (badx, bady) = ed.viewport().w2s(Vec2::new(3.0, 6.0));
        ed.pointer_down(f64::from(v1x), f64::from(v1y), false, false, &settings);
        ed.pointer_move(f64::from(badx), f64::from(bady), &settings);
        assert!(ed.poly_drag_rejected);
        // Dragging UP to (3.0, 0.0) succeeds cleanly!
        let (okx, oky) = ed.viewport().w2s(Vec2::new(3.0, 0.0));
        ed.pointer_move(f64::from(okx), f64::from(oky), &settings);
        assert!(!ed.poly_drag_rejected);
        ed.pointer_up();
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&fp_id).unwrap().geometry {
            assert!((pts[1].y - 0.0).abs() < 1e-6);
        }
    }

    #[test]
    fn per_floor_annotations_no_snap_arrows_highlighter_symbols_colors_and_export() {
        use crate::export::{render_pdf, render_png, render_svg, ExportFormat, ExportOptions, ExportScope, PngScale};

        let mut proj = Project::new_empty("AnnotTest");
        proj.floors.push(Floor::new("First floor"));
        let f0_id = proj.floors[0].id.clone();
        let f1_id = proj.floors[1].id.clone();

        // Reference room on Ground floor
        let room = Footprint::new(
            "Studio",
            ShapeGeometry::Rect {
                x: 1.0,
                y: 1.0,
                w: 5.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        proj.floors[0].rooms.push(Presence::new(&room.id, PresenceRole::Occupied));
        proj.footprints.push(room);

        // Snap ON + Grid ON — annotations MUST NOT snap!
        let mut settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            show_annotations: true,
            ..AppSettings::default()
        };

        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. N-click detail line with Google-Slides-style Start=Dot and End=FilledArrow, NO snapping!
        ed.set_tool(Tool::AnnotLine);
        ed.annot_config.color = "#2563EB".into();
        ed.annot_config.start_arrow = ArrowEnd::Dot;
        ed.annot_config.end_arrow = ArrowEnd::FilledArrow;
        let (sx0, sy0) = ed.viewport().w2s(Vec2::new(2.13, 2.27));
        let (sx1, sy1) = ed.viewport().w2s(Vec2::new(4.87, 3.63));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_up();
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        ed.pointer_down(f64::from(sx1), f64::from(sy1), false, false, &settings);
        ed.pointer_up();
        ed.finish_annot_line();

        let line = &ed.project.floor(&f0_id).unwrap().annotations[0];
        if let AnnotationKind::Line {
            pts,
            start_arrow,
            end_arrow,
            ..
        } = &line.kind
        {
            assert_eq!(pts.len(), 2);
            assert!((pts[0].x - 2.13).abs() < 1e-4, "Annotations must not snap!");
            assert!((pts[1].y - 3.63).abs() < 1e-4, "Annotations must not snap!");
            assert_eq!(*start_arrow, ArrowEnd::Dot);
            assert_eq!(*end_arrow, ArrowEnd::FilledArrow);
        } else {
            panic!("Expected Line annotation");
        }

        // 2. Text note
        let text_id = ed
            .add_text_annotation(Vec2::new(3.5, 0.5), "Main Entry")
            .unwrap();
        ed.set_annotation_color(&text_id, "#16A34A").unwrap();

        // 3. Scribble + Highlighter variant
        ed.set_tool(Tool::AnnotScribble);
        let (p0x, p0y) = ed.viewport().w2s(Vec2::new(1.2, 5.2));
        let (p1x, p1y) = ed.viewport().w2s(Vec2::new(2.7, 5.6));
        ed.pointer_down(f64::from(p0x), f64::from(p0y), false, false, &settings);
        ed.pointer_move(f64::from(p1x), f64::from(p1y), &settings);
        ed.pointer_up();

        ed.set_tool(Tool::AnnotHighlighter);
        let (h0x, h0y) = ed.viewport().w2s(Vec2::new(1.2, 2.0));
        let (h1x, h1y) = ed.viewport().w2s(Vec2::new(5.5, 2.0));
        ed.pointer_down(f64::from(h0x), f64::from(h0y), false, false, &settings);
        ed.pointer_move(f64::from(h1x), f64::from(h1y), &settings);
        ed.pointer_up();

        // 4. Symbols: BreakArrow (from sketch!) + Filled Triangle + Unfilled Circle
        ed.set_tool(Tool::AnnotSymbol);
        ed.annot_config.symbol = SymbolKind::BreakArrow;
        ed.annot_config.color = "#1B2530".into();
        let (bx, by) = ed.viewport().w2s(Vec2::new(7.5, 2.5));
        ed.pointer_down(f64::from(bx), f64::from(by), false, false, &settings);
        ed.pointer_up();

        ed.annot_config.symbol = SymbolKind::Triangle;
        ed.annot_config.symbol_filled = true;
        ed.annot_config.color = "#D97706".into();
        let (tx, ty) = ed.viewport().w2s(Vec2::new(7.5, 4.2));
        ed.pointer_down(f64::from(tx), f64::from(ty), false, false, &settings);
        ed.pointer_up();

        ed.annot_config.symbol = SymbolKind::Circle;
        ed.annot_config.symbol_filled = false;
        let (cx, cy) = ed.viewport().w2s(Vec2::new(9.2, 4.2));
        ed.pointer_down(f64::from(cx), f64::from(cy), false, false, &settings);
        ed.pointer_up();

        assert_eq!(ed.project.floor(&f0_id).unwrap().annotations.len(), 7);
        assert_eq!(ed.project.floor(&f1_id).unwrap().annotations.len(), 0); // Per-floor isolation!
        assert!(ed.project.validate().is_ok());

        // 5. Turning annotations OFF hides them from hit-testing
        settings.show_annotations = false;
        assert!(ed.hit_test_annotation(Vec2::new(7.5, 2.5), settings.show_annotations).is_none());
        settings.show_annotations = true;
        assert!(ed.hit_test_annotation(Vec2::new(7.5, 2.5), settings.show_annotations).is_some());

        // 6. Export SVG, PNG, and Vector PDF with annotations enabled
        let opts = ExportOptions {
            format: ExportFormat::Svg,
            scope: ExportScope::CurrentFloor,
            include_grid: true,
            include_title_block: true,
            include_trace_below: false,
            include_lock_badges: false,
            include_annotations: true,
            png_scale: PngScale::X2,
            ..ExportOptions::default()
        };
        let svg = render_svg(&ed.project, &f0_id, &settings, &opts).unwrap();
        assert!(svg.contains("Main Entry"));
        assert!(svg.contains(r#"stroke-opacity="0.38""#));
        let png = render_png(&ed.project, &f0_id, &settings, &opts).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let pdf = render_pdf(&ed.project, &f0_id, &settings, &opts).unwrap();
        assert!(pdf.starts_with(b"%PDF-1.4\n"));
        assert!(String::from_utf8_lossy(&pdf).contains("/GS1 gs"));

        // 7. Save & reload persistence round-trip preserves all annotations!
        let tmp_dir = std::env::temp_dir().join(format!(
            "architect_io_annot_rt_{}",
            crate::model::now_ms()
        ));
        let store = LocalStore::with_root(&tmp_dir);
        store.save_project(&ed.project).unwrap();
        let (loaded, _, warnings) = store.load_or_seed();
        assert!(warnings.is_empty());
        assert_eq!(loaded[0].floors[0].annotations.len(), 7);
        let _ = std::fs::remove_dir_all(&tmp_dir);

        // Optional visual dump for inspection during verification
        if let Some(dump_dir) = std::env::var_os("ARCHITECT_DUMP_NEW_FEATURES_DIR") {
            let dir = std::path::PathBuf::from(dump_dir);
            let _ = std::fs::create_dir_all(&dir);
            std::fs::write(dir.join("annotations_showcase.svg"), svg.as_bytes()).unwrap();
            std::fs::write(dir.join("annotations_showcase.png"), &png).unwrap();
        }
    }

    #[test]
    fn export_uniform_floor_scale_custom_scale_overflow_warning_and_all_pdf_page_sizes() {
        use crate::export::{
            analyze_export_layout, export_separate_files_to_dir, format_scale_ratio,
            parse_scale_denominator, pick_auto_scale_denom, render_pdf, render_svg, ExportFormat,
            ExportOptions, ExportScale, ExportScope, PageOrientation, PageSizePreset, PageSizeSpec,
            PaperUnit, PDF_PT_PER_M_AT_1_1, STANDARD_EXPORT_SCALES,
        };

        // 1. Standard auto scale ladder: 5, 10, 25, 50, 75, 100, 150, 200, 250, 300, 350, +50...
        assert_eq!(
            &STANDARD_EXPORT_SCALES[..11],
            &[5, 10, 25, 50, 75, 100, 150, 200, 250, 300, 350]
        );
        assert_eq!(pick_auto_scale_denom(3.2), 5.0);
        assert_eq!(pick_auto_scale_denom(5.0), 5.0);
        assert_eq!(pick_auto_scale_denom(8.1), 10.0);
        assert_eq!(pick_auto_scale_denom(24.9), 25.0);
        assert_eq!(pick_auto_scale_denom(49.5), 50.0);
        assert_eq!(pick_auto_scale_denom(50.1), 75.0);
        assert_eq!(pick_auto_scale_denom(76.0), 100.0);
        assert_eq!(pick_auto_scale_denom(101.0), 150.0);
        assert_eq!(pick_auto_scale_denom(320.0), 350.0);
        assert_eq!(pick_auto_scale_denom(365.0), 400.0);
        assert_eq!(pick_auto_scale_denom(520.0), 550.0);
        assert_eq!(pick_auto_scale_denom(710.0), 750.0);

        // 2. Custom scale denominator parsing
        assert!((parse_scale_denominator("50").unwrap() - 50.0).abs() < 1e-9);
        assert!((parse_scale_denominator("1:48").unwrap() - 48.0).abs() < 1e-9);
        assert!((parse_scale_denominator(" 1 : 12.5 ").unwrap() - 12.5).abs() < 1e-9);
        assert_eq!(format_scale_ratio(12.5), "1:12.5");
        assert_eq!(format_scale_ratio(75.0), "1:75");
        assert!(parse_scale_denominator("").is_err());
        assert!(parse_scale_denominator("0").is_err());
        assert!(parse_scale_denominator("-25").is_err());
        assert!(parse_scale_denominator("2:50").is_err());

        // 3. Build a 2-floor project with VERY different footprints (16x10 m vs 4x3 m)
        let mut proj = Project::new_empty("ScaleTest");
        proj.floors.push(Floor::new("Upper Loft"));
        let f0_id = proj.floors[0].id.clone();
        let f1_id = proj.floors[1].id.clone();

        let big_room = Footprint::new(
            "Main Hall",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 10.0,
                rotation: 0.0,
            },
        );
        let small_room = Footprint::new(
            "Loft",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        proj.floors[0]
            .rooms
            .push(Presence::new(&big_room.id, PresenceRole::Occupied));
        proj.floors[1]
            .rooms
            .push(Presence::new(&small_room.id, PresenceRole::Occupied));
        proj.footprints.push(big_room);
        proj.footprints.push(small_room);
        let settings = AppSettings::default();

        // Uniform Auto scale across ALL floors (ISO A4 Landscape -> 16x10 m needs 1:75!)
        let pdf_all_opts = ExportOptions {
            format: ExportFormat::Pdf,
            scope: ExportScope::AllFloorsCombined,
            scale: ExportScale::Auto,
            page_size: PageSizeSpec::default(), // ISO A4 Landscape
            ..ExportOptions::default()
        };
        let rep_all = analyze_export_layout(&proj, &f0_id, &pdf_all_opts);
        assert_eq!(rep_all.resolved_scale_denom, 75.0);
        assert!(!rep_all.has_overflow());

        // Even exporting CurrentFloor on the small Upper Loft resolves to the SAME 1:75 uniform scale!
        let rep_f1 = analyze_export_layout(
            &proj,
            &f1_id,
            &ExportOptions {
                scope: ExportScope::CurrentFloor,
                ..pdf_all_opts.clone()
            },
        );
        assert_eq!(rep_f1.resolved_scale_denom, rep_all.resolved_scale_denom);

        // Multi-page PDF must show SCALE 1:75 on BOTH pages!
        let pdf_bytes = render_pdf(&proj, &f0_id, &settings, &pdf_all_opts).unwrap();
        let pdf_text = String::from_utf8_lossy(&pdf_bytes);
        assert_eq!(pdf_text.matches("SCALE 1:75").count(), 2);

        // Separate SVG files must also share ONE unified scale across all floors!
        let sep_dir = std::env::temp_dir().join(format!(
            "architect_io_uniform_scale_{}",
            crate::model::now_ms()
        ));
        let sep_opts = ExportOptions {
            format: ExportFormat::Svg,
            scope: ExportScope::AllFloorsSeparate,
            scale: ExportScale::Auto,
            ..ExportOptions::default()
        };
        let sep_files = export_separate_files_to_dir(&sep_dir, &proj, &settings, &sep_opts).unwrap();
        assert_eq!(sep_files.len(), 2);
        let svg0 = std::fs::read_to_string(&sep_files[0]).unwrap();
        let svg1 = std::fs::read_to_string(&sep_files[1]).unwrap();
        let svg_rep = analyze_export_layout(&proj, &f0_id, &sep_opts);
        let expected_svg_caption = format!("SCALE {}", format_scale_ratio(svg_rep.resolved_scale_denom));
        assert!(svg0.contains(&expected_svg_caption));
        assert!(svg1.contains(&expected_svg_caption));
        let _ = std::fs::remove_dir_all(&sep_dir);

        // 4. Custom & Fixed scale overflow warning!
        // At 1:25 on A4 Landscape, Ground floor (16x10 m = 640x400 mm) overflows, while Loft (4x3 m = 160x120 mm) fits!
        let tight_opts = ExportOptions {
            format: ExportFormat::Pdf,
            scope: ExportScope::AllFloorsCombined,
            scale: ExportScale::Preset(25),
            page_size: PageSizeSpec::default(),
            ..ExportOptions::default()
        };
        let tight_rep = analyze_export_layout(&proj, &f0_id, &tight_opts);
        assert!(tight_rep.has_overflow());
        assert_eq!(tight_rep.overflowing_floors.len(), 1);
        assert_eq!(tight_rep.overflowing_floors[0].floor_name, "Ground floor");
        assert_eq!(tight_rep.suggested_fit_scale_denom, 75.0);

        // Custom scale 1:40 on A4 Landscape also overflows 16x10 m (400x250 mm > 281x178 mm)
        let custom_tight = ExportOptions {
            scale: ExportScale::Custom(40.0),
            ..tight_opts.clone()
        };
        assert!(analyze_export_layout(&proj, &f0_id, &custom_tight).has_overflow());

        // Switching to ISO A1 Landscape (841x594 mm) makes 1:25 FIT with zero overflow!
        let a1_opts = ExportOptions {
            page_size: PageSizeSpec {
                preset: PageSizePreset::IsoA1,
                orientation: PageOrientation::Landscape,
                ..PageSizeSpec::default()
            },
            ..tight_opts.clone()
        };
        assert!(!analyze_export_layout(&proj, &f0_id, &a1_opts).has_overflow());

        // Exact physical scaling check: 16 m room at Custom 1:40 on A1 Landscape = 16 * PT_PER_M / 40 = 1133.86 pt wide
        let custom_a1 = ExportOptions {
            scale: ExportScale::Custom(40.0),
            ..a1_opts
        };
        let custom_pdf = render_pdf(&proj, &f0_id, &settings, &custom_a1).unwrap();
        let custom_pdf_text = String::from_utf8_lossy(&custom_pdf);
        let expected_w_pt = 16.0 * PDF_PT_PER_M_AT_1_1 / 40.0;
        let expected_h_pt = 10.0 * PDF_PT_PER_M_AT_1_1 / 40.0;
        assert!(custom_pdf_text.contains("SCALE 1:40"));
        assert!(
            custom_pdf_text.contains(&format!("{expected_w_pt:.2} {expected_h_pt:.2} re B")),
            "Expected exact scaled room rect {expected_w_pt:.2} x {expected_h_pt:.2} pt in PDF stream"
        );

        // 5. All 22 standard PDF page presets (ANSI A-E, ISO A4-A0, ISO B4-B1, ARCH A-E3) in Landscape & Portrait!
        let preset_count = PageSizePreset::ALL
            .iter()
            .filter(|&&p| p != PageSizePreset::Custom)
            .count();
        assert_eq!(preset_count, 22);
        for &preset in PageSizePreset::ALL {
            if preset == PageSizePreset::Custom {
                continue;
            }
            for orient in [PageOrientation::Landscape, PageOrientation::Portrait] {
                let spec = PageSizeSpec {
                    preset,
                    orientation: orient,
                    ..PageSizeSpec::default()
                };
                let (w_pt, h_pt) = spec.dimensions_pt().unwrap();
                if orient == PageOrientation::Landscape {
                    assert!(w_pt > h_pt, "{preset} landscape width must exceed height");
                } else {
                    assert!(h_pt > w_pt, "{preset} portrait height must exceed width");
                }
                let p_opts = ExportOptions {
                    format: ExportFormat::Pdf,
                    scope: ExportScope::CurrentFloor,
                    page_size: spec,
                    ..ExportOptions::default()
                };
                let bytes = render_pdf(&proj, &f0_id, &settings, &p_opts).unwrap();
                let txt = String::from_utf8_lossy(&bytes);
                let expected_box = format!("/MediaBox [0 0 {w_pt:.2} {h_pt:.2}]");
                assert!(
                    txt.contains(&expected_box),
                    "Missing {expected_box} for {preset} {orient:?}"
                );
            }
        }

        // 6. Custom PDF page sizes across all paper units (mm, cm, in, ft, m, pt) + validation
        let custom_cases = [
            (PaperUnit::Millimeters, 420.0, 297.0),
            (PaperUnit::Centimeters, 50.0, 35.0),
            (PaperUnit::Inches, 24.0, 18.0),
            (PaperUnit::Feet, 3.0, 2.0),
            (PaperUnit::Meters, 0.8, 0.6),
            (PaperUnit::Points, 1000.0, 700.0),
        ];
        for (unit, w, h) in custom_cases {
            let spec = PageSizeSpec {
                preset: PageSizePreset::Custom,
                orientation: PageOrientation::Landscape,
                custom_w: w,
                custom_h: h,
                custom_unit: unit,
            };
            let (w_pt, h_pt) = spec.dimensions_pt().unwrap();
            assert!((w_pt - unit.to_points(w)).abs() < 1e-6);
            assert!((h_pt - unit.to_points(h)).abs() < 1e-6);
            let bytes = render_pdf(
                &proj,
                &f0_id,
                &settings,
                &ExportOptions {
                    format: ExportFormat::Pdf,
                    scope: ExportScope::CurrentFloor,
                    page_size: spec,
                    ..ExportOptions::default()
                },
            )
            .unwrap();
            let txt = String::from_utf8_lossy(&bytes);
            assert!(txt.contains(&format!("/MediaBox [0 0 {w_pt:.2} {h_pt:.2}]")));
        }

        // Reject invalid custom page sizes cleanly
        let bad_tiny = PageSizeSpec {
            preset: PageSizePreset::Custom,
            custom_w: 1.0,
            custom_h: 1.0,
            custom_unit: PaperUnit::Centimeters,
            ..PageSizeSpec::default()
        };
        assert!(bad_tiny.dimensions_pt().is_err());

        // SVG export with custom scale also reflects exact scale caption
        let svg_custom = render_svg(
            &proj,
            &f0_id,
            &settings,
            &ExportOptions {
                format: ExportFormat::Svg,
                scope: ExportScope::CurrentFloor,
                scale: ExportScale::Custom(60.0),
                ..ExportOptions::default()
            },
        )
        .unwrap();
        assert!(svg_custom.contains("SCALE 1:60"));
    }

    #[test]
    fn room_label_dims_and_area_toggle_independently_on_canvas_and_exports() {
        use crate::export::{render_pdf, render_svg, ExportFormat, ExportOptions, ExportScope};

        let mut proj = Project::new_empty("VisibilityTest");
        let f0_id = proj.floors[0].id.clone();
        let fp = Footprint::new(
            "Kitchen",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 5.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let fp_id = fp.id.clone();
        proj.floors[0]
            .rooms
            .push(Presence::new(&fp_id, PresenceRole::Occupied));
        proj.footprints.push(fp);

        let settings = AppSettings::default();
        let mut ed = EditorState::open(proj);
        let svg_opts = ExportOptions {
            format: ExportFormat::Svg,
            scope: ExportScope::CurrentFloor,
            include_title_block: false,
            ..ExportOptions::default()
        };
        let pdf_opts = ExportOptions {
            format: ExportFormat::Pdf,
            scope: ExportScope::CurrentFloor,
            include_title_block: false,
            ..ExportOptions::default()
        };

        // 1. Default: Label, Dims, and Area all visible (compact no-space unit format on exports)
        let svg_all = render_svg(&ed.project, &f0_id, &settings, &svg_opts).unwrap();
        assert!(svg_all.contains(">Kitchen<"));
        assert!(svg_all.contains(">5.00m × 4.00m<"));
        assert!(svg_all.contains(">20.00m²<"));

        // 2. Hide Dims ONLY -> Label and Area remain visible!
        ed.set_footprint_annotations(&fp_id, None, Some(false), None);
        let svg_no_dims = render_svg(&ed.project, &f0_id, &settings, &svg_opts).unwrap();
        assert!(svg_no_dims.contains(">Kitchen<"));
        assert!(!svg_no_dims.contains("5.00m × 4.00m"));
        assert!(svg_no_dims.contains(">20.00m²<"));
        let pdf_no_dims = String::from_utf8_lossy(
            &render_pdf(&ed.project, &f0_id, &settings, &pdf_opts).unwrap(),
        )
        .into_owned();
        assert!(pdf_no_dims.contains("(Kitchen)"));
        assert!(!pdf_no_dims.contains("5.00m"));
        assert!(pdf_no_dims.contains("20.00m"));

        // 3. Hide Label too -> ONLY Area visible!
        ed.set_footprint_annotations(&fp_id, Some(false), None, None);
        let svg_area_only = render_svg(&ed.project, &f0_id, &settings, &svg_opts).unwrap();
        assert!(!svg_area_only.contains(">Kitchen<"));
        assert!(!svg_area_only.contains("5.00m × 4.00m"));
        assert!(svg_area_only.contains(">20.00m²<"));

        // 4. Show Dims, hide Area -> ONLY Dims visible!
        ed.set_footprint_annotations(&fp_id, Some(false), Some(true), Some(false));
        let svg_dims_only = render_svg(&ed.project, &f0_id, &settings, &svg_opts).unwrap();
        assert!(!svg_dims_only.contains(">Kitchen<"));
        assert!(svg_dims_only.contains(">5.00m × 4.00m<"));
        assert!(!svg_dims_only.contains("20.00m²"));

        // 5. Undo restores previous state (area-only)
        ed.undo();
        let fp_after_undo = ed.project.footprint(&fp_id).unwrap();
        assert!(!fp_after_undo.show_label);
        assert!(!fp_after_undo.show_dims);
        assert!(fp_after_undo.show_area);

        // 6. Legacy JSON without `show_area` deserializes with `show_area = true`!
        let legacy_json = r#"{
            "id": "fp_old",
            "label": "Legacy",
            "geometry": { "type": "rect", "x": 0.0, "y": 0.0, "w": 4.0, "h": 3.0 },
            "category_id": null,
            "fill": null,
            "area_lock": false,
            "area_target": null,
            "show_label": true,
            "show_dims": false
        }"#;
        let legacy_fp: Footprint = serde_json::from_str(legacy_json).unwrap();
        assert!(legacy_fp.show_label);
        assert!(!legacy_fp.show_dims);
        assert!(legacy_fp.show_area);
    }

    #[test]
    fn export_preview_layouts_match_pdf_png_svg_across_all_scopes_and_page_sizes() {
        use crate::export::{
            build_export_preview_sheets, ExportFormat, ExportOptions, ExportScale, ExportScope,
            PageOrientation, PageSizePreset, PageSizeSpec, PaperUnit,
        };

        let demos = demo_projects();
        let hillside = &demos[0]; // 3 floors
        let ground_id = &hillside.floors[0].id;
        let settings = AppSettings::default();

        // 1. Multi-page PDF on ISO A3 Portrait -> 3 sheets, exact A3 portrait dimensions, uniform scale!
        let a3_spec = PageSizeSpec {
            preset: PageSizePreset::IsoA3,
            orientation: PageOrientation::Portrait,
            ..PageSizeSpec::default()
        };
        let (exp_w, exp_h) = a3_spec.dimensions_pt().unwrap();
        let pdf_sheets = build_export_preview_sheets(
            hillside,
            ground_id,
            &settings,
            &ExportOptions {
                format: ExportFormat::Pdf,
                scope: ExportScope::AllFloorsCombined,
                page_size: a3_spec,
                scale: ExportScale::Auto,
                ..ExportOptions::default()
            },
        )
        .unwrap();
        assert_eq!(pdf_sheets.len(), 3);
        let shared_pdf_denom = pdf_sheets[0].scale_denom;
        for (i, s) in pdf_sheets.iter().enumerate() {
            assert!((s.sheet_w - exp_w).abs() < 1e-6);
            assert!((s.sheet_h - exp_h).abs() < 1e-6);
            assert_eq!(s.scale_denom, shared_pdf_denom);
            assert_eq!(s.panels.len(), 1);
            assert_eq!(s.panels[0].floor_idx, i);
            assert!(s.title_block.is_some());
        }

        // 2. Combined SVG/PNG board -> 1 sheet with 3 panels at ONE identical world_scale!
        for fmt in [ExportFormat::Svg, ExportFormat::Png] {
            let comb = build_export_preview_sheets(
                hillside,
                ground_id,
                &settings,
                &ExportOptions {
                    format: fmt,
                    scope: ExportScope::AllFloorsCombined,
                    scale: ExportScale::Auto,
                    ..ExportOptions::default()
                },
            )
            .unwrap();
            assert_eq!(comb.len(), 1);
            assert_eq!(comb[0].panels.len(), 3);
            let ws0 = comb[0].panels[0].world_scale;
            for p in &comb[0].panels {
                assert!((p.world_scale - ws0).abs() < 1e-9);
                assert!(p.header.is_some());
            }
        }

        // 3. Separate files (PNG & SVG & PDF) -> 3 sheets all at ONE uniform scale!
        for fmt in ExportFormat::ALL {
            let sep = build_export_preview_sheets(
                hillside,
                ground_id,
                &settings,
                &ExportOptions {
                    format: *fmt,
                    scope: ExportScope::AllFloorsSeparate,
                    scale: ExportScale::Custom(60.0),
                    page_size: PageSizeSpec {
                        preset: PageSizePreset::Custom,
                        custom_w: 40.0,
                        custom_h: 30.0,
                        custom_unit: PaperUnit::Centimeters,
                        ..PageSizeSpec::default()
                    },
                    ..ExportOptions::default()
                },
            )
            .unwrap();
            assert_eq!(sep.len(), 3);
            for s in &sep {
                assert!((s.scale_denom - 60.0).abs() < 1e-9);
                assert_eq!(s.panels.len(), 1);
            }
        }

        // 4. Single-floor PDF/PNG/SVG -> 1 sheet for active floor
        for fmt in ExportFormat::ALL {
            let single = build_export_preview_sheets(
                hillside,
                ground_id,
                &settings,
                &ExportOptions {
                    format: *fmt,
                    scope: ExportScope::CurrentFloor,
                    ..ExportOptions::default()
                },
            )
            .unwrap();
            assert_eq!(single.len(), 1);
            assert_eq!(single[0].panels[0].floor_id, *ground_id);
        }
    }

    #[test]
    fn snapped_rooms_against_l_shape_and_free_draw_never_occlude_center_labels() {
        // L-shape occupying left arm [0..2, 0..6] and bottom arm [0..6, 4..6]; empty notch [2..6, 0..4].
        let l_geom = ShapeGeometry::L {
            x: 0.0,
            y: 0.0,
            w: 6.0,
            h: 6.0,
            leg_w: 2.0,
            leg_h: 2.0,
            rotation: 0.0,
        };
        // Small room snapped flush into the L-shape's inner corner at (2, 2)..(4, 4)
        let small_in_notch = ShapeGeometry::Rect {
            x: 2.0,
            y: 2.0,
            w: 2.0,
            h: 2.0,
            rotation: 0.0,
        };
        assert!(!l_geom.contains_point_strict(small_in_notch.center(), 0.02));
        // Even a point right ON the snapped shared wall (x=2.0, y=3.0) is NOT strictly inside L!
        assert!(!l_geom.contains_point_strict(Vec2::new(2.0, 3.0), 0.02));

        // Concave Free-Draw polygon with a snapped room right beside its edge & pocket
        let poly_geom = ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(0.0, 0.0),
                Vec2::new(6.0, 0.0),
                Vec2::new(6.0, 2.0),
                Vec2::new(3.0, 2.0),
                Vec2::new(3.0, 6.0),
                Vec2::new(0.0, 6.0),
            ],
        };
        let snapped_to_poly = ShapeGeometry::Rect {
            x: 3.0,
            y: 2.0,
            w: 2.5,
            h: 3.0,
            rotation: 0.0,
        };
        assert!(!poly_geom.contains_point_strict(snapped_to_poly.center(), 0.02));
        assert!(!poly_geom.contains_point_strict(Vec2::new(3.0, 3.5), 0.02));

        // Conversely, a room genuinely stacked ON TOP covering the center DOES report strict occlusion!
        let overlapping_top = ShapeGeometry::Rect {
            x: 2.0,
            y: 2.0,
            w: 4.0,
            h: 4.0,
            rotation: 0.0,
        };
        assert!(overlapping_top.contains_point_strict(snapped_to_poly.center(), 0.02));
    }

    #[test]
    fn text_leader_snaps_to_geometry_follows_move_rotate_and_exports() {
        use crate::editor::AnnotHandle;
        use crate::export::{render_pdf, render_svg, ExportFormat, ExportOptions, ExportScope};
        use crate::model::{Annotation, LeaderAnchorMode};

        let mut proj = Project::new_empty("LeaderTest");
        let f0_id = proj.floors[0].id.clone();

        let rect = Footprint::new(
            "Kitchen",
            ShapeGeometry::Rect {
                x: 2.0,
                y: 2.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let rect_id = rect.id.clone();
        let rect_pr = Presence::new(&rect_id, PresenceRole::Occupied);
        let rect_pr_id = rect_pr.id.clone();
        proj.floors[0].rooms.push(rect_pr);
        proj.footprints.push(rect);

        let settings = AppSettings::default();
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Place Text annotation outside room and enable leader via checkbox action
        let text_id = ed
            .add_text_annotation(Vec2::new(9.0, 2.0), "Island")
            .unwrap();
        ed.set_text_leader(&text_id, true);
        let handles = ed.active_annot_handles();
        assert_eq!(handles.len(), 1);
        assert_eq!(handles[0].0, AnnotHandle::LeaderTip);

        // 2. Drag leader tip near top-right corner (6.0, 2.0) -> snaps & attaches to Vertex!
        let (hx, hy) = ed.viewport().w2s(handles[0].1);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(6.08, 2.05));
        ed.pointer_down(f64::from(hx), f64::from(hy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.pointer_up();

        let an = ed.project.floor(&f0_id).unwrap().annotations[0].clone();
        let tip0 = an.resolved_leader_tip(&ed.project, &f0_id).unwrap();
        assert!((tip0.x - 6.0).abs() < 1e-6 && (tip0.y - 2.0).abs() < 1e-6);
        if let AnnotationKind::Text {
            leader_attach: Some(att),
            ..
        } = &an.kind
        {
            assert_eq!(att.fp_id, rect_id);
            assert!(matches!(att.mode, LeaderAnchorMode::Vertex { .. }));
        } else {
            panic!("Expected leader to attach to rect vertex");
        }

        // 3. Move the room (+3.0, +1.5) -> leader tip stays attached and moves to (9.0, 3.5)!
        ed.select_presence(&rect_pr_id, false);
        ed.nudge_selection(3.0, 1.5);
        let an_moved = &ed.project.floor(&f0_id).unwrap().annotations[0];
        let tip_moved = an_moved.resolved_leader_tip(&ed.project, &f0_id).unwrap();
        assert!((tip_moved.x - 9.0).abs() < 1e-6);
        assert!((tip_moved.y - 3.5).abs() < 1e-6);

        // 4. Drag the text box itself -> text moves, attached leader tip stays pinned to the room!
        ed.select_annotation(&text_id);
        let (ax0, ay0) = ed.viewport().w2s(Vec2::new(9.0, 2.0));
        let (ax1, ay1) = ed.viewport().w2s(Vec2::new(11.0, 1.0));
        ed.pointer_down(f64::from(ax0), f64::from(ay0), false, false, &settings);
        ed.pointer_move(f64::from(ax1), f64::from(ay1), &settings);
        ed.pointer_up();
        let an_text_moved = &ed.project.floor(&f0_id).unwrap().annotations[0];
        let tip_still_pinned = an_text_moved.resolved_leader_tip(&ed.project, &f0_id).unwrap();
        assert!((tip_still_pinned.x - 9.0).abs() < 1e-6);
        assert!((tip_still_pinned.y - 3.5).abs() < 1e-6);

        // 5. Export SVG & PDF both include the leader polyline/arrow and text
        let svg = render_svg(
            &ed.project,
            &f0_id,
            &settings,
            &ExportOptions {
                format: ExportFormat::Svg,
                scope: ExportScope::CurrentFloor,
                ..ExportOptions::default()
            },
        )
        .unwrap();
        assert!(svg.contains("Island"));
        assert!(svg.contains("<polyline ") || svg.contains("<line "));
        assert!(svg.contains("<polygon ")); // Filled arrowhead

        let pdf = render_pdf(
            &ed.project,
            &f0_id,
            &settings,
            &ExportOptions {
                format: ExportFormat::Pdf,
                scope: ExportScope::CurrentFloor,
                ..ExportOptions::default()
            },
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains("(Island)"));

        // 6. Deleting the room cleanly detaches the leader without losing its tip coordinates
        ed.select_presence(&rect_pr_id, false);
        ed.delete_selected();
        let an_detached = &ed.project.floor(&f0_id).unwrap().annotations[0];
        if let AnnotationKind::Text {
            has_leader,
            leader_tip,
            leader_attach,
            ..
        } = &an_detached.kind
        {
            assert!(*has_leader);
            assert!(leader_attach.is_none());
            let pt = leader_tip.unwrap();
            assert!((pt.x - 9.0).abs() < 1e-6 && (pt.y - 3.5).abs() < 1e-6);
        } else {
            panic!("Expected Text annotation");
        }

        // 7. Legacy JSON without leader fields still loads cleanly
        let legacy = r##"{
            "id": "an_old",
            "color": "#DC2626",
            "stroke_width": 2.0,
            "kind": { "type": "text", "pos": { "x": 1.0, "y": 2.0 }, "content": "Old Note", "font_size": 14.0, "bold": false }
        }"##;
        let parsed: Annotation = serde_json::from_str(legacy).unwrap();
        assert!(parsed.is_valid());
        assert!(matches!(
            parsed.kind,
            AnnotationKind::Text {
                has_leader: false,
                leader_attach: None,
                ..
            }
        ));
    }

    #[test]
    fn annotative_text_size_20_steps_and_global_area_split_affect_exports() {
        use crate::export::{render_pdf, render_svg, ExportFormat, ExportOptions, ExportScope};
        use crate::model::{DEFAULT_TEXT_SIZE_STEP, TEXT_SIZE_SCALES, TEXT_SIZE_STEPS};

        // 1. 20 strictly increasing text size steps, default step 8 = 1.00x
        assert_eq!(TEXT_SIZE_STEPS, 20);
        assert_eq!(TEXT_SIZE_SCALES.len(), 20);
        assert!((TEXT_SIZE_SCALES[(DEFAULT_TEXT_SIZE_STEP - 1) as usize] - 1.0).abs() < 1e-9);
        for w in TEXT_SIZE_SCALES.windows(2) {
            assert!(w[1] > w[0], "Text size steps must strictly increase");
        }

        let mut proj = Project::new_empty("TextSizeAndAreaTest");
        let f0_id = proj.floors[0].id.clone();
        let fp = Footprint::new(
            "Studio",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 5.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        proj.floors[0]
            .rooms
            .push(Presence::new(&fp.id, PresenceRole::Occupied));
        proj.footprints.push(fp);

        let opts_svg = ExportOptions {
            format: ExportFormat::Svg,
            scope: ExportScope::CurrentFloor,
            include_title_block: false,
            ..ExportOptions::default()
        };
        let opts_pdf = ExportOptions {
            format: ExportFormat::Pdf,
            scope: ExportScope::CurrentFloor,
            include_title_block: false,
            ..ExportOptions::default()
        };

        // 2. Global Dims OFF + Area ON -> area shown, dims hidden (in BOTH SVG & PDF!)
        let mut settings = AppSettings {
            show_dims: false,
            show_area: true,
            text_size_step: 8,
            ..AppSettings::default()
        };
        let svg_area_only = render_svg(&proj, &f0_id, &settings, &opts_svg).unwrap();
        assert!(svg_area_only.contains(">Studio<"));
        assert!(!svg_area_only.contains("5.00m × 4.00m"));
        assert!(svg_area_only.contains(">20.00m²<"));

        // 3. Global Dims ON + Area OFF -> dims shown, area hidden!
        settings.show_dims = true;
        settings.show_area = false;
        let svg_dims_only = render_svg(&proj, &f0_id, &settings, &opts_svg).unwrap();
        assert!(svg_dims_only.contains(">5.00m × 4.00m<"));
        assert!(!svg_dims_only.contains("20.00m²"));

        // 4. Exports inherit annotative text_size_step (step 1 vs step 20)
        settings.show_area = true;
        settings.text_size_step = 1;
        let svg_small = render_svg(&proj, &f0_id, &settings, &opts_svg).unwrap();
        let pdf_small =
            String::from_utf8_lossy(&render_pdf(&proj, &f0_id, &settings, &opts_pdf).unwrap())
                .into_owned();
        settings.text_size_step = 20;
        let svg_large = render_svg(&proj, &f0_id, &settings, &opts_svg).unwrap();
        let pdf_large =
            String::from_utf8_lossy(&render_pdf(&proj, &f0_id, &settings, &opts_pdf).unwrap())
                .into_owned();

        let expected_small_svg = format!(r#"font-size="{:.1}""#, 13.0 * TEXT_SIZE_SCALES[0]);
        let expected_large_svg = format!(r#"font-size="{:.1}""#, 13.0 * TEXT_SIZE_SCALES[19]);
        assert!(svg_small.contains(&expected_small_svg));
        assert!(svg_large.contains(&expected_large_svg));

        let expected_small_pdf = format!("/F2 {:.2} Tf", 9.0 * TEXT_SIZE_SCALES[0]);
        let expected_large_pdf = format!("/F2 {:.2} Tf", 9.0 * TEXT_SIZE_SCALES[19]);
        assert!(pdf_small.contains(&expected_small_pdf));
        assert!(pdf_large.contains(&expected_large_pdf));
    }

    #[test]
    fn unattached_text_leader_move_only_handle_moves_text_without_moving_leader() {
        use crate::editor::AnnotHandle;

        let proj = Project::new_empty("TextMoveOnlyTest");
        let f0_id = proj.floors[0].id.clone();
        let settings = AppSettings::default();
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;

        // Place text on empty floor and turn on leader -> unattached!
        let text_id = ed
            .add_text_annotation(Vec2::new(5.0, 5.0), "Note A")
            .unwrap();
        ed.set_text_leader(&text_id, true);

        let handles = ed.active_annot_handles();
        assert_eq!(handles.len(), 2);
        let (_, tip_before) = handles
            .iter()
            .find(|(h, _)| *h == AnnotHandle::LeaderTip)
            .copied()
            .unwrap();
        let (_, move_handle_pos) = handles
            .iter()
            .find(|(h, _)| *h == AnnotHandle::TextMoveOnly)
            .copied()
            .unwrap();

        // Drag from TextMoveOnly handle by (+2.0, -1.5) -> text moves, leader tip stays fixed!
        let (sx0, sy0) = ed.viewport().w2s(move_handle_pos);
        let (sx1, sy1) = ed.viewport().w2s(Vec2::new(
            move_handle_pos.x + 2.0,
            move_handle_pos.y - 1.5,
        ));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        ed.pointer_up();

        let an = &ed.project.floor(&f0_id).unwrap().annotations[0];
        if let AnnotationKind::Text {
            pos,
            leader_tip,
            leader_attach,
            ..
        } = &an.kind
        {
            assert!(leader_attach.is_none());
            assert!((pos.x - 7.0).abs() < 1e-5);
            assert!((pos.y - 3.5).abs() < 1e-5);
            let tip_after = leader_tip.unwrap();
            assert!((tip_after.x - tip_before.x).abs() < 1e-5);
            assert!((tip_after.y - tip_before.y).abs() < 1e-5);
        } else {
            panic!("Expected Text annotation");
        }
    }

    #[test]
    fn annotations_ctrl_click_multi_select_bulk_move_recolor_and_delete() {
        let proj = Project::new_empty("AnnotMultiSelectTest");
        let f0_id = proj.floors[0].id.clone();
        let settings = AppSettings::default();
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;

        let id1 = ed.add_text_annotation(Vec2::new(2.0, 2.0), "Alpha").unwrap();
        let id2 = ed.add_text_annotation(Vec2::new(6.0, 2.0), "Beta").unwrap();
        let id3 = ed.add_text_annotation(Vec2::new(10.0, 2.0), "Gamma").unwrap();
        ed.set_tool(Tool::Select);

        // Plain click Alpha -> selects only Alpha
        let (x1, y1) = ed.viewport().w2s(Vec2::new(2.0, 2.0));
        ed.pointer_down(f64::from(x1), f64::from(y1), false, false, &settings);
        ed.pointer_up();
        assert_eq!(ed.selected_annotations, vec![id1.clone()]);

        // Ctrl+click Beta and Gamma -> selects all 3
        let (x2, y2) = ed.viewport().w2s(Vec2::new(6.0, 2.0));
        ed.pointer_down(f64::from(x2), f64::from(y2), true, false, &settings);
        ed.pointer_up();
        let (x3, y3) = ed.viewport().w2s(Vec2::new(10.0, 2.0));
        ed.pointer_down(f64::from(x3), f64::from(y3), true, false, &settings);
        ed.pointer_up();
        assert_eq!(ed.selected_annotations.len(), 3);

        // Ctrl+click Beta again -> toggles Beta OFF (leaving Alpha & Gamma)
        ed.pointer_down(f64::from(x2), f64::from(y2), true, false, &settings);
        ed.pointer_up();
        assert_eq!(ed.selected_annotations, vec![id1.clone(), id3.clone()]);

        // Drag Alpha by (+1.0, +2.0) -> BOTH Alpha & Gamma move, Beta stays put!
        let (x1_dst, y1_dst) = ed.viewport().w2s(Vec2::new(3.0, 4.0));
        ed.pointer_down(f64::from(x1), f64::from(y1), false, false, &settings);
        ed.pointer_move(f64::from(x1_dst), f64::from(y1_dst), &settings);
        ed.pointer_up();

        let fl = ed.project.floor(&f0_id).unwrap();
        let pos_of = |id: &str| match &fl.annotations.iter().find(|a| a.id == id).unwrap().kind {
            AnnotationKind::Text { pos, .. } => *pos,
            _ => unreachable!(),
        };
        assert!((pos_of(&id1).x - 3.0).abs() < 1e-5 && (pos_of(&id1).y - 4.0).abs() < 1e-5);
        assert!((pos_of(&id2).x - 6.0).abs() < 1e-5 && (pos_of(&id2).y - 2.0).abs() < 1e-5);
        assert!((pos_of(&id3).x - 11.0).abs() < 1e-5 && (pos_of(&id3).y - 4.0).abs() < 1e-5);

        // Bulk recolor applies to both Alpha & Gamma, not Beta
        ed.set_selected_annotations_color("#2563EB").unwrap();
        let fl = ed.project.floor(&f0_id).unwrap();
        assert_eq!(fl.annotations.iter().find(|a| a.id == id1).unwrap().color, "#2563EB");
        assert_eq!(fl.annotations.iter().find(|a| a.id == id3).unwrap().color, "#2563EB");
        assert_ne!(fl.annotations.iter().find(|a| a.id == id2).unwrap().color, "#2563EB");

        // Delete removes both Alpha & Gamma in one step; Undo brings both back
        ed.delete_selected();
        assert_eq!(ed.project.floor(&f0_id).unwrap().annotations.len(), 1);
        assert_eq!(ed.project.floor(&f0_id).unwrap().annotations[0].id, id2);
        ed.undo();
        assert_eq!(ed.project.floor(&f0_id).unwrap().annotations.len(), 3);
    }

    #[test]
    fn directional_box_selection_left_to_right_window_vs_right_to_left_crossing() {
        let mut proj = Project::new_empty("DirectionalMarqueeTest");
        let r1 = Footprint::new(
            "Room A",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let r2 = Footprint::new(
            "Room B",
            ShapeGeometry::Rect {
                x: 6.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let pr1 = Presence::new(&r1.id, PresenceRole::Occupied);
        let pr2 = Presence::new(&r2.id, PresenceRole::Occupied);
        let pr1_id = pr1.id.clone();
        let pr2_id = pr2.id.clone();
        proj.floors[0].rooms.push(pr1);
        proj.floors[0].rooms.push(pr2);
        proj.footprints.push(r1);
        proj.footprints.push(r2);

        let settings = AppSettings::default();
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 100.0;
        ed.viewport_mut().pan_y = 100.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Left-to-Right marquee (-1, -1) -> (7, 5): fully covers Room A, only touches Room B!
        let (lx0, ly0) = ed.viewport().w2s(Vec2::new(-1.0, -1.0));
        let (lx1, ly1) = ed.viewport().w2s(Vec2::new(7.0, 5.0));
        ed.pointer_down(f64::from(lx0), f64::from(ly0), false, false, &settings);
        ed.pointer_move(f64::from(lx1), f64::from(ly1), &settings);
        ed.pointer_up();
        assert_eq!(ed.selection, vec![pr1_id.clone()]);

        // 2. Right-to-Left marquee (7, 5) -> (-1, -1): exact same box reversed -> selects BOTH!
        ed.pointer_down(f64::from(lx1), f64::from(ly1), false, false, &settings);
        ed.pointer_move(f64::from(lx0), f64::from(ly0), &settings);
        ed.pointer_up();
        assert_eq!(ed.selection.len(), 2);
        assert!(ed.selection.contains(&pr1_id));
        assert!(ed.selection.contains(&pr2_id));

        // 3. Right-to-Left marquee clipping ONLY a tiny 0.2 m corner of Room B selects Room B!
        let (rx0, ry0) = ed.viewport().w2s(Vec2::new(11.0, 5.0));
        let (rx1, ry1) = ed.viewport().w2s(Vec2::new(9.8, 3.8));
        ed.pointer_down(f64::from(rx0), f64::from(ry0), false, false, &settings);
        ed.pointer_move(f64::from(rx1), f64::from(ry1), &settings);
        ed.pointer_up();
        assert_eq!(ed.selection, vec![pr2_id]);

        // 4. Left-to-Right marquee starting in empty space (5.0, -1.0) -> (6.5, 0.5) clips Room B but does NOT enclose it -> selects NOTHING!
        let (lx_clip0, ly_clip0) = ed.viewport().w2s(Vec2::new(5.0, -1.0));
        let (lx_clip1, ly_clip1) = ed.viewport().w2s(Vec2::new(6.5, 0.5));
        ed.pointer_down(f64::from(lx_clip0), f64::from(ly_clip0), false, false, &settings);
        ed.pointer_move(f64::from(lx_clip1), f64::from(ly_clip1), &settings);
        ed.pointer_up();
        assert!(ed.selection.is_empty());
    }

    #[test]
    fn rotated_rect_and_l_resize_and_move_preserve_snapping() {
        use crate::geometry::rotate_pt;
        use crate::snap::SnapKind;

        let mut proj = Project::new_empty("RotatedSnapTest");

        // Room A: slightly rotated 10° rectangle (4.0 x 2.0)
        let rot_10 = 10.0_f64.to_radians();
        let rect_a = Footprint::new(
            "Tilted Rect",
            ShapeGeometry::Rect {
                x: 1.0,
                y: 2.0,
                w: 4.0,
                h: 2.0,
                rotation: rot_10,
            },
        );
        // Room B: reference room at x = 8.0..11.0, y = 2.0..5.0 (left wall at x = 8.0)
        let rect_b = Footprint::new(
            "Ref Room",
            ShapeGeometry::Rect {
                x: 8.0,
                y: 2.0,
                w: 3.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        // Room C: rotated 20° L-shape
        let rot_20 = 20.0_f64.to_radians();
        let l_room = Footprint::new(
            "Tilted L",
            ShapeGeometry::L {
                x: 1.0,
                y: 8.0,
                w: 4.0,
                h: 3.0,
                leg_w: 1.5,
                leg_h: 1.2,
                rotation: rot_20,
            },
        );

        let a_id = rect_a.id.clone();
        let c_id = l_room.id.clone();
        let pr_a = Presence::new(&a_id, PresenceRole::Occupied);
        let pr_b = Presence::new(&rect_b.id, PresenceRole::Occupied);
        let pr_c = Presence::new(&c_id, PresenceRole::Occupied);
        let pr_a_id = pr_a.id.clone();
        let pr_c_id = pr_c.id.clone();
        proj.floors[0].rooms.extend([pr_a, pr_b, pr_c]);
        proj.footprints.extend([rect_a, rect_b, l_room]);

        let settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0; // tol_world = 8 / 40 = 0.20 m

        // 1. Elongate 10°-rotated Rect E handle in open space -> snaps handle onto the nearest
        //    visible world grid line (x = 6.50 m) with NO extra measurement bracket line!
        ed.select_presence(&pr_a_id, false);
        let g0 = ed.project.footprint(&a_id).unwrap().geometry.clone();
        let pivot0 = Vec2::new(3.0, 3.0);
        let w_mid0 = rotate_pt(Vec2::new(1.0, 3.0), pivot0, rot_10);
        let u10 = Vec2::new(rot_10.cos(), rot_10.sin());
        let e_handle = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (hx, hy) = ed.viewport().w2s(e_handle.pos);
        // Drag so handle approaches vertical grid line x = 6.50 m (far from Room B at x = 8..11)
        let t_grid_x = (6.50 - w_mid0.x) / u10.x;
        let raw_target_grid = Vec2::new(
            w_mid0.x + u10.x * (t_grid_x - 0.05),
            w_mid0.y + u10.y * (t_grid_x - 0.05),
        );
        let (tx, ty) = ed.viewport().w2s(raw_target_grid);
        ed.pointer_down(f64::from(hx), f64::from(hy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.active_snaps
                .iter()
                .any(|h| h.kind == SnapKind::Grid && h.guides.is_empty()),
            "Expected clean world-Grid snap with no extra bracket on tilted Rect resize, got {:?}",
            ed.active_snaps
        );
        ed.pointer_up();
        if let ShapeGeometry::Rect { x, y, w, h, rotation } = ed.project.footprint(&a_id).unwrap().geometry {
            let e_mid1 = rotate_pt(Vec2::new(x + w, y + h * 0.5), Vec2::new(x + w * 0.5, y + h * 0.5), rotation);
            assert!(
                (e_mid1.x - 6.5).abs() < 1e-6,
                "Expected handle snapped onto vertical grid line x=6.50m, got x={}",
                e_mid1.x
            );
            assert!((h - 2.0).abs() < 1e-6);
            // West edge midpoint remained pinned in world space!
            let w_mid1 = rotate_pt(Vec2::new(x, y + h * 0.5), Vec2::new(x + w * 0.5, y + h * 0.5), rotation);
            assert!(w_mid1.dist(w_mid0) < 1e-6);
        } else {
            panic!("Expected Rect");
        }

        // 2. Elongate 10°-rotated Rect E handle toward Room B's VERTICAL wall line (x = 8.0) ->
        //    snaps handle onto x = 8.0 with a vertical dashed AlignX guide from Room B's corner!
        let t_align_x = (8.0 - w_mid0.x) / u10.x;
        let e_handle2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (hx2, hy2) = ed.viewport().w2s(e_handle2.pos);
        let near_align_x = Vec2::new(
            w_mid0.x + u10.x * (t_align_x - 0.06),
            w_mid0.y + u10.y * (t_align_x - 0.06),
        );
        let (tx2, ty2) = ed.viewport().w2s(near_align_x);
        ed.pointer_down(f64::from(hx2), f64::from(hy2), false, false, &settings);
        ed.pointer_move(f64::from(tx2), f64::from(ty2), &settings);
        assert!(
            ed.active_snaps.iter().any(|h| {
                matches!(
                    h.kind,
                    SnapKind::Vertex | SnapKind::Midpoint | SnapKind::AlignX | SnapKind::AlignY
                )
            }),
            "Expected geometry alignment snap to Room B vertical line x=8.0, got {:?}",
            ed.active_snaps
        );
        ed.pointer_up();
        if let ShapeGeometry::Rect { x, y, w, h, rotation } = ed.project.footprint(&a_id).unwrap().geometry {
            let e_mid2 = rotate_pt(Vec2::new(x + w, y + h * 0.5), Vec2::new(x + w * 0.5, y + h * 0.5), rotation);
            // Either handle/corner aligned with Room B's x=8.0 wall or moving edge touched Room B's midpoint (8, 3.5)!
            let corners = ed.project.footprint(&a_id).unwrap().geometry.outline_polygon().unwrap();
            let on_wall_8 = (e_mid2.x - 8.0).abs() < 1e-5
                || (corners[1].x - 8.0).abs() < 1e-5
                || (corners[2].x - 8.0).abs() < 1e-5
                || (w - ((8.0 - w_mid0.x) * u10.x + (3.5 - w_mid0.y) * u10.y)).abs() < 1e-5
                || (w - ((8.0 - w_mid0.x) * u10.x + (5.0 - w_mid0.y) * u10.y)).abs() < 1e-5;
            assert!(on_wall_8, "Expected East edge aligned with Room B x=8.0, got e_mid={e_mid2:?}");
        }

        // 2b. Vertical/horizontal alignment when Room B is far above (y = -5..-2, x = 8..11):
        //     dragging tilted Rect E handle crosses x = 8.0 -> emits strict VERTICAL AlignX line!
        let mut align_proj = Project::new_empty("TiltedOrthoAlignTest");
        let tilted = Footprint::new(
            "Tilted",
            ShapeGeometry::Rect {
                x: 1.0,
                y: 4.0,
                w: 4.0,
                h: 2.0,
                rotation: 30.0_f64.to_radians(),
            },
        );
        let upper = Footprint::new(
            "Upper Ref",
            ShapeGeometry::Rect {
                x: 8.0,
                y: -4.0,
                w: 3.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        let tilted_id = tilted.id.clone();
        let pr_t = Presence::new(&tilted_id, PresenceRole::Occupied);
        let pr_t_id = pr_t.id.clone();
        align_proj.floors[0]
            .rooms
            .extend([pr_t, Presence::new(&upper.id, PresenceRole::Occupied)]);
        align_proj.footprints.extend([tilted, upper]);
        let mut aed = EditorState::open(align_proj);
        aed.viewport_mut().pan_x = 0.0;
        aed.viewport_mut().pan_y = 0.0;
        aed.viewport_mut().zoom = 40.0;
        aed.select_presence(&pr_t_id, false);
        let r30 = 30.0_f64.to_radians();
        let u30 = Vec2::new(r30.cos(), r30.sin());
        let w_mid_30 = rotate_pt(Vec2::new(1.0, 5.0), Vec2::new(3.0, 5.0), r30);
        let t_x8 = (8.0 - w_mid_30.x) / u30.x;
        let eh30 = aed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (ehx, ehy) = aed.viewport().w2s(eh30.pos);
        let near_x8 = Vec2::new(
            w_mid_30.x + u30.x * (t_x8 - 0.05),
            w_mid_30.y + u30.y * (t_x8 - 0.05),
        );
        let (nx8, ny8) = aed.viewport().w2s(near_x8);
        aed.pointer_down(f64::from(ehx), f64::from(ehy), false, false, &settings);
        aed.pointer_move(f64::from(nx8), f64::from(ny8), &settings);
        let align_hit = aed
            .active_snaps
            .iter()
            .find(|h| h.kind == SnapKind::AlignX)
            .expect("Expected vertical AlignX snap to Upper Ref x=8.0");
        assert_eq!(align_hit.guides.len(), 1);
        assert!((align_hit.guides[0].from.x - 8.0).abs() < 1e-6);
        assert!((align_hit.guides[0].to.x - 8.0).abs() < 1e-6);
        aed.pointer_up();
        let eh30_after = aed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        assert!(
            (eh30_after.pos.x - 8.0).abs() < 1e-6,
            "Expected E handle snapped to vertical line x=8.0, got {:?}",
            eh30_after.pos
        );

        // 3. Drag unlocked SE corner of 10°-rotated Rect near Room B's bottom-left vertex (8.0, 5.0) -> SE corner lands EXACTLY on (8.0, 5.0)!
        let target_v = Vec2::new(8.0, 5.0);
        ed.project.footprint_mut(&a_id).unwrap().geometry = g0.clone();
        let se_handle = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::SE)
            .unwrap();
        let (shx, shy) = ed.viewport().w2s(se_handle.pos);
        let (stx, sty) = ed.viewport().w2s(Vec2::new(7.94, 4.95));
        ed.pointer_down(f64::from(shx), f64::from(shy), false, false, &settings);
        ed.pointer_move(f64::from(stx), f64::from(sty), &settings);
        assert!(
            ed.active_snaps.iter().any(|h| h.kind == SnapKind::Vertex),
            "Expected direct Vertex snap on SE corner drag"
        );
        ed.pointer_up();
        let corners = ed.project.footprint(&a_id).unwrap().geometry.outline_polygon().unwrap();
        assert!(
            corners[2].dist(target_v) < 1e-6,
            "Expected SE corner at (8,5), got {:?}",
            corners[2]
        );

        // 4. 45°-rotated Rect with Area Lock ON (8.0 m²): E drag snaps cleanly onto vertical grid line
        //    AND inverts compensator h so area == 8.00 m² EXACTLY!
        let fp_a = ed.project.footprint_mut(&a_id).unwrap();
        fp_a.geometry = ShapeGeometry::Rect {
            x: 1.0,
            y: 2.0,
            w: 4.0,
            h: 2.0,
            rotation: std::f64::consts::FRAC_PI_4,
        };
        fp_a.area_lock = true;
        fp_a.area_target = Some(8.0);
        let e_45 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (e45x, e45y) = ed.viewport().w2s(e_45.pos);
        let u45 = Vec2::new(
            std::f64::consts::FRAC_PI_4.cos(),
            std::f64::consts::FRAC_PI_4.sin(),
        );
        let w_mid_45 = rotate_pt(
            Vec2::new(1.0, 3.0),
            Vec2::new(3.0, 3.0),
            std::f64::consts::FRAC_PI_4,
        );
        // Drag near grid line x = 5.50 m
        let t_45_x = (5.50 - w_mid_45.x) / u45.x;
        let drag_45 = Vec2::new(
            w_mid_45.x + u45.x * (t_45_x - 0.04),
            w_mid_45.y + u45.y * (t_45_x - 0.04),
        );
        let (d45x, d45y) = ed.viewport().w2s(drag_45);
        ed.pointer_down(f64::from(e45x), f64::from(e45y), false, false, &settings);
        ed.pointer_move(f64::from(d45x), f64::from(d45y), &settings);
        ed.pointer_up();
        let locked_geom = ed.project.footprint(&a_id).unwrap().geometry.clone();
        if let ShapeGeometry::Rect { w, h, .. } = locked_geom {
            assert!((w * h - 8.0).abs() < AREA_EPS, "Expected exact locked area 8.0, got {}", w * h);
        }

        // 5. 90°-rotated Rect in open grid space snaps E edge directly to world Y grid line!
        let mut grid90_proj = Project::new_empty("Grid90Test");
        let r90 = Footprint::new(
            "Rot90",
            ShapeGeometry::Rect {
                x: 1.0,
                y: 2.0,
                w: 4.0,
                h: 2.0,
                rotation: std::f64::consts::FRAC_PI_2,
            },
        );
        let pr90 = Presence::new(&r90.id, PresenceRole::Occupied);
        let pr90_id = pr90.id.clone();
        grid90_proj.floors[0].rooms.push(pr90);
        grid90_proj.footprints.push(r90);
        let mut g90_ed = EditorState::open(grid90_proj);
        g90_ed.viewport_mut().pan_x = 0.0;
        g90_ed.viewport_mut().pan_y = 0.0;
        g90_ed.viewport_mut().zoom = 40.0;
        g90_ed.select_presence(&pr90_id, false);
        let e_90 = g90_ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap(); // at (3.0, 5.0)
        let (e90x, e90y) = g90_ed.viewport().w2s(e_90.pos);
        // Drag downward toward y = 6.46 -> snaps cleanly to world grid line y = 6.50!
        let (d90x, d90y) = g90_ed.viewport().w2s(Vec2::new(3.0, 6.46));
        g90_ed.pointer_down(f64::from(e90x), f64::from(e90y), false, false, &settings);
        g90_ed.pointer_move(f64::from(d90x), f64::from(d90y), &settings);
        g90_ed.pointer_up();
        let e_90_after = g90_ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        assert!(
            (e_90_after.pos.y - 6.5).abs() < 1e-6,
            "Expected 90°-rotated East edge on world grid y=6.5, got {}",
            e_90_after.pos.y
        );

        // 6. Rotated 20° L-shape E handle snaps to world grid line AND preserves exact area lock!
        ed.select_presence(&pr_c_id, false);
        let l_area0 = ed.project.footprint(&c_id).unwrap().geometry.area();
        ed.toggle_area_lock(&c_id, true);
        let l_e = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (lex, ley) = ed.viewport().w2s(l_e.pos);
        let u20 = Vec2::new(rot_20.cos(), rot_20.sin());
        // Pull outward so E handle approaches vertical grid line x = 5.50 m (keeps nh > min_h)
        let dt_l = (5.50 - l_e.pos.x) / u20.x;
        let drag_l = Vec2::new(
            l_e.pos.x + u20.x * (dt_l - 0.04),
            l_e.pos.y + u20.y * (dt_l - 0.04),
        );
        let (dlx, dly) = ed.viewport().w2s(drag_l);
        ed.pointer_down(f64::from(lex), f64::from(ley), false, false, &settings);
        ed.pointer_move(f64::from(dlx), f64::from(dly), &settings);
        assert!(
            ed.active_snaps
                .iter()
                .any(|h| h.kind == SnapKind::Grid && h.guides.is_empty()),
            "Expected clean Grid snap on rotated L-shape resize, got {:?}",
            ed.active_snaps
        );
        ed.pointer_up();
        let l_after = ed.project.footprint(&c_id).unwrap().geometry.clone();
        assert!((l_after.area() - l_area0).abs() < AREA_EPS);

        // 7. Moving a 45°-rotated Rect near Room B's vertex (8.0, 2.0) snaps actual rotated corner vertex-to-vertex!
        ed.select_presence(&pr_a_id, false);
        ed.project.footprint_mut(&a_id).unwrap().geometry = ShapeGeometry::Rect {
            x: 2.0,
            y: 1.0,
            w: 3.0,
            h: 2.0,
            rotation: std::f64::consts::FRAC_PI_4,
        };
        let pts_before = ed.project.footprint(&a_id).unwrap().geometry.outline_polygon().unwrap();
        let center_before = ed.project.footprint(&a_id).unwrap().geometry.center();
        let corner_ne = pts_before[1]; // actual rotated NE vertex
        let target_b_tl = Vec2::new(8.0, 2.0);
        // Move so corner_ne lands within 0.05 m of (8.0, 2.0)
        let move_dx = (target_b_tl.x - corner_ne.x) - 0.05;
        let move_dy = (target_b_tl.y - corner_ne.y) + 0.04;
        let (mx0, my0) = ed.viewport().w2s(center_before);
        let (mx1, my1) = ed.viewport().w2s(Vec2::new(center_before.x + move_dx, center_before.y + move_dy));
        ed.pointer_down(f64::from(mx0), f64::from(my0), false, false, &settings);
        ed.pointer_move(f64::from(mx1), f64::from(my1), &settings);
        assert!(
            ed.active_snaps.iter().any(|h| h.kind == SnapKind::Vertex),
            "Expected vertex-to-vertex snap when moving 45°-rotated Rect"
        );
        ed.pointer_up();
        let pts_after = ed.project.footprint(&a_id).unwrap().geometry.outline_polygon().unwrap();
        assert!(
            pts_after[1].dist(target_b_tl) < 1e-6,
            "Expected rotated NE corner snapped to (8,2), got {:?}",
            pts_after[1]
        );

        // 8. Distant parallel-wall alignment: two 45°-rotated rooms separated across the floor
        //    snap collinearly wall-to-wall with a crisp Align guide!
        let mut parallel_proj = Project::new_empty("ParallelWallAlignTest");
        let r_a = Footprint::new(
            "Wing A",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 2.0,
                rotation: std::f64::consts::FRAC_PI_4,
            },
        );
        // Place Wing B 6m perpendicular along v45, with its East wall at dist = 5.30m from Wing A's West wall
        let u45 = Vec2::new(
            std::f64::consts::FRAC_PI_4.cos(),
            std::f64::consts::FRAC_PI_4.sin(),
        );
        let v45 = Vec2::new(-u45.y, u45.x);
        let a_w_mid = rotate_pt(
            Vec2::new(0.0, 1.0),
            Vec2::new(2.0, 1.0),
            std::f64::consts::FRAC_PI_4,
        );
        let b_center = Vec2::new(
            a_w_mid.x + u45.x * 3.3 + v45.x * 6.0,
            a_w_mid.y + u45.y * 3.3 + v45.y * 6.0,
        ); // w = 4.0 -> East wall at dist = 3.3 + 2.0 = 5.30 m from a_w_mid!
        let r_b = Footprint::new(
            "Wing B",
            ShapeGeometry::Rect {
                x: b_center.x - 2.0,
                y: b_center.y - 1.0,
                w: 4.0,
                h: 2.0,
                rotation: std::f64::consts::FRAC_PI_4,
            },
        );
        let ra_id = r_a.id.clone();
        let pra = Presence::new(&ra_id, PresenceRole::Occupied);
        let pra_id = pra.id.clone();
        let prb = Presence::new(&r_b.id, PresenceRole::Occupied);
        parallel_proj.floors[0].rooms.extend([pra, prb]);
        parallel_proj.footprints.extend([r_a, r_b]);

        let mut ped = EditorState::open(parallel_proj);
        ped.viewport_mut().pan_x = 0.0;
        ped.viewport_mut().pan_y = 0.0;
        ped.viewport_mut().zoom = 40.0;
        ped.select_presence(&pra_id, false);

        let pe = ped
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (pex, pey) = ped.viewport().w2s(pe.pos);
        // Drag near w = 5.24 m (within 0.06 m of Wing B's parallel East wall at 5.30 m!)
        let p_drag = Vec2::new(a_w_mid.x + u45.x * 5.24, a_w_mid.y + u45.y * 5.24);
        let (pdx, pdy) = ped.viewport().w2s(p_drag);
        ped.pointer_down(f64::from(pex), f64::from(pey), false, false, &settings);
        ped.pointer_move(f64::from(pdx), f64::from(pdy), &settings);
        assert!(
            ped.active_snaps.iter().any(|h| {
                matches!(
                    h.kind,
                    SnapKind::AlignX | SnapKind::AlignY | SnapKind::AlignLine
                ) && !h.guides.is_empty()
            }),
            "Expected collinear parallel-wall Align snap with visible guide line, got {:?}",
            ped.active_snaps
        );
        ped.pointer_up();
        if let ShapeGeometry::Rect { w, .. } = ped.project.footprint(&ra_id).unwrap().geometry {
            assert!((w - 5.3).abs() < 1e-6, "Expected parallel-wall aligned w=5.30m, got {w}");
        }
    }

    #[test]
    fn revamped_edge_extension_snapping_rotated_rect_triangle_freedraw_toggle_and_midpoints() {
        use crate::geometry::SnapProvider;
        use crate::snap::{SnapKind, FREE_DRAW_SHOOT_SNAP_LINES};

        // Sanity: easy off-switch constant exists and defaults to true
        const { assert!(FREE_DRAW_SHOOT_SNAP_LINES) };

        let mut proj = Project::new_empty("RevampSnapTest");
        // 1. Right triangle with vertical left edge (x=0), horizontal bottom edge (y=4),
        //    and 45° sloped hypotenuse from (0,0) -> (4,4) (equation y = x).
        let tri = Footprint::new(
            "Right Tri",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(0.0, 0.0),
                    Vec2::new(4.0, 4.0),
                    Vec2::new(0.0, 4.0),
                ],
            },
        );
        // 2. 30°-rotated square centered at (12, 2)
        let rot30 = 30.0_f64.to_radians();
        let rot_sq = Footprint::new(
            "Rot Square",
            ShapeGeometry::Rect {
                x: 10.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: rot30,
            },
        );
        // 3. Free-draw room with a diagonal edge from (20, 0) -> (24, 2) (slope 0.5, line y = 0.5*(x-20))
        let poly = Footprint::new(
            "Free Poly",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(20.0, 0.0),
                    Vec2::new(24.0, 2.0),
                    Vec2::new(24.0, 6.0),
                    Vec2::new(20.0, 6.0),
                ],
            },
        );
        // 4. Circle (out of scope for edge lines — keeps existing behavior)
        let circ = Footprint::new(
            "Round",
            ShapeGeometry::Circle {
                cx: -6.0,
                cy: 2.0,
                r: 2.0,
            },
        );

        let fl_id = proj.floors[0].id.clone();
        for fp in [&tri, &rot_sq, &poly, &circ] {
            proj.floors[0]
                .rooms
                .push(Presence::new(&fp.id, PresenceRole::Occupied));
        }
        let rot_sq_edges = rot_sq.geometry.outline_polygon().unwrap();
        proj.footprints.extend([tri, rot_sq, poly, circ]);

        // A. Right triangle sloped hypotenuse (0,0)->(4,4) shoots out snapping line y = x far out to (7,7)!
        let mut snap = SnapContext::build(&proj, &fl_id, &[], true, false, 0.5, 40.0);
        let q_hyp = snap.snap_point(Vec2::new(7.0, 7.08));
        assert!(
            (q_hyp.x - q_hyp.y).abs() < 1e-6,
            "Expected snap onto triangle hypotenuse extension y=x, got {q_hyp:?}"
        );
        let hits_hyp = snap.take_hits();
        assert!(
            hits_hyp
                .iter()
                .any(|h| h.kind == SnapKind::AlignLine && !h.guides.is_empty()),
            "Expected AlignLine guide from triangle hypotenuse, got {hits_hyp:?}"
        );

        // B. 30°-rotated square edge shoots out a 30°-rotated snapping line!
        let e0_a = rot_sq_edges[0];
        let e0_b = rot_sq_edges[1];
        let e0_len = e0_a.dist(e0_b);
        let e0_dir = Vec2::new((e0_b.x - e0_a.x) / e0_len, (e0_b.y - e0_a.y) / e0_len);
        let e0_perp = Vec2::new(-e0_dir.y, e0_dir.x);
        // Point 3 m beyond e0_b along the 30° edge, offset 0.06 m perpendicularly
        let far_on_line = Vec2::new(e0_b.x + e0_dir.x * 3.0, e0_b.y + e0_dir.y * 3.0);
        let query_rot = Vec2::new(
            far_on_line.x + e0_perp.x * 0.06,
            far_on_line.y + e0_perp.y * 0.06,
        );
        let q_rot = snap.snap_point(query_rot);
        let perp_err = ((q_rot.x - e0_a.x) * e0_perp.x + (q_rot.y - e0_a.y) * e0_perp.y).abs();
        assert!(
            perp_err < 1e-6,
            "Expected snap onto 30°-rotated square edge line, perp_err={perp_err}"
        );
        let hits_rot = snap.take_hits();
        assert!(hits_rot.iter().any(|h| h.kind == SnapKind::AlignLine));

        // C. Free-draw room with `free_draw_shoot_lines = true` shoots out diagonal line y = 0.5*(x-20) to (27, 3.5)!
        let q_poly_on = snap.snap_point(Vec2::new(27.0, 3.57));
        let expected_err_on = ((q_poly_on.y - 0.5 * (q_poly_on.x - 20.0)).abs()) / (1.25_f64.sqrt());
        assert!(
            expected_err_on < 1e-6,
            "Expected snap onto Free-Draw diagonal extension when enabled, got {q_poly_on:?}"
        );

        // D. Easy off-switch (`free_draw_shoot_lines = false`):
        //    1) Far extension (27, 3.57) does NOT snap!
        //    2) Direct finite edge segment of the Free-Draw room at (21.4, 0.76) STILL snaps (`SnapKind::Edge`)!
        let mut snap_off =
            SnapContext::build_with_options(&proj, &fl_id, &[], true, false, 0.5, 40.0, false);
        let q_far_off = snap_off.snap_point(Vec2::new(27.0, 3.57));
        assert!(
            q_far_off.dist(Vec2::new(27.0, 3.57)) < 1e-9,
            "Free-draw extension line must not fire when off-switch is false, got {q_far_off:?}"
        );
        let q_seg_off = snap_off.snap_point(Vec2::new(21.4, 0.76));
        let seg_hits = snap_off.take_hits();
        assert!(
            seg_hits.iter().any(|h| h.kind == SnapKind::Edge),
            "Free-draw finite edge segment must still snap when off-switch is false, got {seg_hits:?}"
        );
        let seg_perp_err =
            ((q_seg_off.y - 0.5 * (q_seg_off.x - 20.0)).abs()) / (1.25_f64.sqrt());
        assert!(seg_perp_err < 1e-6);

        // E. Midpoint snapping: triangle hypotenuse midpoint (2.0, 2.0) and free-draw diagonal midpoint (22.0, 1.0)
        let q_mid_tri = snap.snap_point(Vec2::new(2.05, 1.96));
        assert!(q_mid_tri.dist(Vec2::new(2.0, 2.0)) < 1e-9);
        assert!(snap.take_hits().iter().any(|h| h.kind == SnapKind::Midpoint));

        let q_mid_poly = snap_off.snap_point(Vec2::new(22.04, 1.03));
        assert!(q_mid_poly.dist(Vec2::new(22.0, 1.0)) < 1e-9);
        assert!(snap_off
            .take_hits()
            .iter()
            .any(|h| h.kind == SnapKind::Midpoint));

        // F. Unrotated Rectangle resizing its East handle ALSO snaps onto the triangle's sloped hypotenuse line!
        let rect_near = ShapeGeometry::Rect {
            x: 1.0,
            y: 6.0,
            w: 4.0,
            h: 2.0,
            rotation: 0.0,
        };
        // E handle midpoint is at y = 7.0; triangle hypotenuse line y = x crosses y = 7.0 at x = 7.0!
        let res_rect = ShapeGeometry::drag_handle(
            &rect_near,
            HandleId::E,
            Vec2::new(6.93, 7.0),
            Vec2::new(5.0, 7.0),
            false,
            8.0,
            &mut snap,
        );
        if let ShapeGeometry::Rect { x, w, .. } = res_rect.geometry {
            assert!(
                ((x + w) - 7.0).abs() < 1e-6,
                "Expected unrotated Rect East edge to snap to triangle hypotenuse line at x=7.0, got {}",
                x + w
            );
        }
        assert!(snap.take_hits().iter().any(|h| h.kind == SnapKind::AlignLine));
    }

    #[test]
    fn concave_free_draw_room_label_avoids_reflex_corner_and_centers_naturally() {
        use crate::geometry::point_in_polygon;

        // 1. Exact L-shaped free-draw room from user's screenshot wrapping around Room 20
        //    Left vertical arm: x=0..4.5, y=0..13; Bottom horizontal arm: x=0..23, y=8.5..13.
        //    Reflex concave corner is at (4.5, 8.5)!
        let l_poly = ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(0.0, 0.0),
                Vec2::new(4.5, 0.0),
                Vec2::new(4.5, 8.5),
                Vec2::new(23.0, 8.5),
                Vec2::new(23.0, 13.0),
                Vec2::new(0.0, 13.0),
            ],
        };
        let anchor = l_poly.center();
        let pts = l_poly.outline_polygon().unwrap();
        assert!(point_in_polygon(anchor, &pts), "Anchor must lie inside polygon");
        // Must NOT sit near the concave reflex corner (4.5, 8.5) — must center inside the roomy bottom arm!
        assert!(
            anchor.dist(Vec2::new(4.5, 8.5)) > 3.0,
            "Anchor landed too close to reflex corner (4.5, 8.5): {anchor:?}"
        );
        assert!(
            anchor.y > 9.5 && anchor.y < 12.0 && anchor.x > 8.0 && anchor.x < 15.0,
            "Expected label centered cleanly in bottom horizontal arm (~11.5, ~10.75), got {anchor:?}"
        );

        // 2. U-shaped courtyard polygon (area centroid falls outside in the courtyard!)
        let u_poly = ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(0.0, 0.0),
                Vec2::new(3.0, 0.0),
                Vec2::new(3.0, 8.0),
                Vec2::new(13.0, 8.0),
                Vec2::new(13.0, 0.0),
                Vec2::new(16.0, 0.0),
                Vec2::new(16.0, 12.0),
                Vec2::new(0.0, 12.0),
            ],
        };
        let u_anchor = u_poly.center();
        assert!(point_in_polygon(u_anchor, &u_poly.outline_polygon().unwrap()));
        assert!(
            u_anchor.y > 9.0 && u_anchor.y < 11.0 && (u_anchor.x - 8.0).abs() < 1.5,
            "Expected U-shape label centered in bottom wing (~8.0, ~10.0), got {u_anchor:?}"
        );

        // 3. Convex free-draw rectangle -> lands at exact geometric center (5.0, 2.0)
        let rect_poly = ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(0.0, 0.0),
                Vec2::new(10.0, 0.0),
                Vec2::new(10.0, 4.0),
                Vec2::new(0.0, 4.0),
            ],
        };
        let r_anchor = rect_poly.center();
        assert!(
            r_anchor.dist(Vec2::new(5.0, 2.0)) < 0.05,
            "Expected convex rect center ~(5, 2), got {r_anchor:?}"
        );
    }

    #[test]
    fn room_glue_coupled_resize_area_lock_warnings_direct_seam_drag_and_persistence() {
        use crate::model::WallRef;

        let mut proj = Project::new_empty("GlueTest");
        // Room A: [0..4] x [0..3] (East wall = edge 1 at x = 4)
        let room_a = Footprint::new(
            "Room A",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        // Room B: [4..8] x [0..3] (West wall = edge 3 at x = 4, North wall = edge 0 at y = 0)
        let room_b = Footprint::new(
            "Room B",
            ShapeGeometry::Rect {
                x: 4.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        // Room C: [4..8] x [-3..0] (South wall = edge 2 at y = 0, touching Room B's North wall!)
        let room_c = Footprint::new(
            "Room C",
            ShapeGeometry::Rect {
                x: 4.0,
                y: -3.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        // Circle (must be rejected by Glue tool!)
        let circle = Footprint::new(
            "Round",
            ShapeGeometry::Circle {
                cx: 14.0,
                cy: 2.0,
                r: 1.5,
            },
        );

        let a_id = room_a.id.clone();
        let b_id = room_b.id.clone();
        let c_id = room_c.id.clone();
        let pr_a = Presence::new(&a_id, PresenceRole::Occupied);
        let pr_b = Presence::new(&b_id, PresenceRole::Occupied);
        let pr_c = Presence::new(&c_id, PresenceRole::Occupied);
        let pr_circ = Presence::new(&circle.id, PresenceRole::Occupied);
        let pr_a_id = pr_a.id.clone();
        proj.floors[0].rooms.extend([pr_a, pr_b, pr_c, pr_circ]);
        proj.footprints.extend([room_a, room_b, room_c, circle]);

        let settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 200.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Glue Room A's East wall <-> Room B's West wall with ONE CLICK in Tool::Glue!
        ed.set_tool(Tool::Glue);
        let (sx, sy) = ed.viewport().w2s(Vec2::new(4.0, 1.5));
        let toast = ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        assert!(toast.is_some());
        assert_eq!(ed.project.glues.len(), 1);
        assert!(ed.project.validate().is_ok());

        // Circle cannot be glued!
        let (cx, cy) = ed.viewport().w2s(Vec2::new(14.0, 2.0));
        let circ_warn = ed.pointer_down(f64::from(cx), f64::from(cy), false, false, &settings);
        assert!(circ_warn.is_some());
        assert_eq!(ed.project.glues.len(), 1);

        // 2. Select Room A and drag its East handle right to x = 5.5 -> Room A grows to 5.5, Room B shrinks to 2.5!
        ed.set_tool(Tool::Select);
        ed.select_presence(&pr_a_id, false);
        let e_h = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (hx, hy) = ed.viewport().w2s(e_h.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(5.5, 1.5));
        ed.pointer_down(f64::from(hx), f64::from(hy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();

        if let (
            ShapeGeometry::Rect { x: ax, w: aw, .. },
            ShapeGeometry::Rect { x: bx, w: bw, .. },
        ) = (
            &ed.project.footprint(&a_id).unwrap().geometry,
            &ed.project.footprint(&b_id).unwrap().geometry,
        ) {
            assert!((ax + aw - 5.5).abs() < 1e-6);
            assert!((*aw - 5.5).abs() < 1e-6);
            assert!((*bx - 5.5).abs() < 1e-6);
            assert!((*bw - 2.5).abs() < 1e-6);
        }

        // 3. Area-lock Room B (current area = 2.5 * 3.0 = 7.5 m²) -> dragging A's East handle to x = 5.0
        //    grows B.w to 3.0 and automatically compensates B.h = 2.5 (exact 7.5 m²)!
        ed.toggle_area_lock(&b_id, true);
        let e_h2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (h2x, h2y) = ed.viewport().w2s(e_h2.pos);
        let (t2x, t2y) = ed.viewport().w2s(Vec2::new(5.0, 1.5));
        ed.pointer_down(f64::from(h2x), f64::from(h2y), false, false, &settings);
        ed.pointer_move(f64::from(t2x), f64::from(t2y), &settings);
        assert!(ed.glue_drag_warning.is_none());
        // Now push way past Room B's right wall (x = 7.8 -> B.w = 0.2 < MIN_DIM) -> BLOCKED with mouse warning!
        let (badx, bady) = ed.viewport().w2s(Vec2::new(7.8, 1.5));
        ed.pointer_move(f64::from(badx), f64::from(bady), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|m| m.contains("Locked area") && m.contains("Room B")),
            "Expected mouse-following locked-area warning for Room B, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        // Room B remained at its last valid coupled state (w = 3.0, h = 2.5, area = 7.5 exact)!
        let b_after = ed.project.footprint(&b_id).unwrap().geometry.clone();
        assert!((b_after.area() - 7.5).abs() < AREA_EPS);

        // 4. Glue Room B's North wall to Room C's South wall (Edge Case 2):
        //    Room B still has a FREE South wall, so dragging Room A <-> Room B wall succeeds cleanly
        //    by keeping North glued while South compensates to preserve exact 7.5 m²!
        ed.glue_walls(
            WallRef {
                fp_id: b_id.clone(),
                edge_index: 0,
            },
            WallRef {
                fp_id: c_id.clone(),
                edge_index: 2,
            },
        )
        .unwrap();
        let b_north_before = ed.project.footprint(&b_id).unwrap().geometry.wall_edge(0).unwrap();
        let e_h3 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (h3x, h3y) = ed.viewport().w2s(e_h3.pos);
        let (t3x, t3y) = ed.viewport().w2s(Vec2::new(4.0, 1.5));
        ed.pointer_down(f64::from(h3x), f64::from(h3y), false, false, &settings);
        ed.pointer_move(f64::from(t3x), f64::from(t3y), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "Free South wall on Room B must compensate cleanly when only North is glued, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        let b_after_ec2 = ed.project.footprint(&b_id).unwrap().geometry.clone();
        assert!((b_after_ec2.area() - 7.5).abs() < AREA_EPS);
        let b_north_after = b_after_ec2.wall_edge(0).unwrap();
        assert!(
            (b_north_after.0.y - b_north_before.0.y).abs() < 1e-6,
            "North wall must remain strictly glued at y={}",
            b_north_before.0.y
        );
        // Undo step 4 back to x = 5.0 so step 4b & step 5 test cleanly!
        ed.undo();

        // 4b. Glue a 4th room (Room D) to Room B's South wall as well -> now BOTH North and South
        //     orthogonal walls are glued, so dragging Room A <-> Room B MUST block with warning!
        let b_bb = ed.project.footprint(&b_id).unwrap().geometry.bbox();
        let room_d = Footprint::new(
            "Room D",
            ShapeGeometry::Rect {
                x: b_bb.x,
                y: b_bb.max_y(),
                w: b_bb.w,
                h: 2.0,
                rotation: 0.0,
            },
        );
        let d_id = room_d.id.clone();
        ed.project.floors[0]
            .rooms
            .push(Presence::new(&d_id, PresenceRole::Occupied));
        ed.project.footprints.push(room_d);
        ed.glue_walls(
            WallRef {
                fp_id: b_id.clone(),
                edge_index: 2,
            },
            WallRef {
                fp_id: d_id.clone(),
                edge_index: 0,
            },
        )
        .unwrap();
        let e_h3b = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (h3bx, h3by) = ed.viewport().w2s(e_h3b.pos);
        let (t3bx, t3by) = ed.viewport().w2s(Vec2::new(4.0, 1.5));
        ed.pointer_down(f64::from(h3bx), f64::from(h3by), false, false, &settings);
        ed.pointer_move(f64::from(t3bx), f64::from(t3by), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|m| m.contains("Locked area") && m.contains("Room B")),
            "Expected locked-area warning when BOTH North & South orthogonal walls are glued, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();

        // 5. Unlock Room B, clear selection, and DIRECTLY DRAG the glued seam in Tool::Select!
        ed.toggle_area_lock(&b_id, false);
        ed.clear_selection();
        let seam_pt = Vec2::new(5.0, 1.5);
        let (dsx, dsy) = ed.viewport().w2s(seam_pt);
        let (dtx, dty) = ed.viewport().w2s(Vec2::new(3.5, 1.5));
        ed.pointer_down(f64::from(dsx), f64::from(dsy), false, false, &settings);
        ed.pointer_move(f64::from(dtx), f64::from(dty), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        if let (
            ShapeGeometry::Rect { w: aw, .. },
            ShapeGeometry::Rect { x: bx, w: bw, .. },
        ) = (
            &ed.project.footprint(&a_id).unwrap().geometry,
            &ed.project.footprint(&b_id).unwrap().geometry,
        ) {
            assert!((*aw - 3.5).abs() < 1e-6);
            assert!((*bx - 3.5).abs() < 1e-6);
            assert!((*bw - 4.5).abs() < 1e-6);
        }

        // 6. Save & reload persistence round-trip preserves glues cleanly!
        let tmp_dir = std::env::temp_dir().join(format!(
            "architect_io_glue_rt_{}",
            crate::model::now_ms()
        ));
        let store = LocalStore::with_root(&tmp_dir);
        store.save_project(&ed.project).unwrap();
        let (loaded, _, warnings) = store.load_or_seed();
        assert!(warnings.is_empty());
        assert_eq!(loaded[0].glues.len(), 3);
        assert!(loaded[0].validate().is_ok());
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn glued_area_locked_room_cannot_break_glues_on_unglued_handle_or_numeric_edit() {
        use crate::editor::GeometryNumericEdit;
        use crate::geometry::walls_collinearity_error;
        use crate::model::WallRef;

        // Reproduce the exact bug scenario:
        // Room 18 (left) glued to Room 22 (West), Room 23 (top) glued to Room 22 (North),
        // and Room 22 is AREA-LOCKED. Dragging Room 22's UNGLUED East or South handle must
        // NEVER tear Room 22 off Room 23 or Room 18 — it must block and show a mouse warning!
        let mut proj = Project::new_empty("GlueLockIntegrity");
        let r18 = Footprint::new(
            "Room 18",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 6.0,
                h: 4.5,
                rotation: 0.0,
            },
        );
        let r22 = Footprint::new(
            "Room 22",
            ShapeGeometry::Rect {
                x: 6.0,
                y: 1.0,
                w: 6.0,
                h: 2.5,
                rotation: 0.0,
            },
        );
        let r23 = Footprint::new(
            "Room 23",
            ShapeGeometry::Rect {
                x: 6.5,
                y: -3.0,
                w: 4.5,
                h: 4.0,
                rotation: 0.0,
            },
        );
        // Also test a Triangle glued to a Rect where tilting the glued edge by dragging a vertex
        // must also be blocked rather than breaking the glue!
        let tri = Footprint::new(
            "Tri Wing",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(20.0, 0.0),
                    Vec2::new(24.0, 0.0),
                    Vec2::new(22.0, -3.0),
                ],
            },
        );
        let tri_base = Footprint::new(
            "Base Rect",
            ShapeGeometry::Rect {
                x: 20.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );

        let id18 = r18.id.clone();
        let id22 = r22.id.clone();
        let id23 = r23.id.clone();
        let id_tri = tri.id.clone();
        let id_base = tri_base.id.clone();
        let pr18 = Presence::new(&id18, PresenceRole::Occupied);
        let pr22 = Presence::new(&id22, PresenceRole::Occupied);
        let pr23 = Presence::new(&id23, PresenceRole::Occupied);
        let pr_tri = Presence::new(&id_tri, PresenceRole::Occupied);
        let pr_base = Presence::new(&id_base, PresenceRole::Occupied);
        let pr22_id = pr22.id.clone();
        let pr_tri_id = pr_tri.id.clone();
        proj.floors[0]
            .rooms
            .extend([pr18, pr22, pr23, pr_tri, pr_base]);
        proj.footprints.extend([r18, r22, r23, tri, tri_base]);

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 220.0;
        ed.viewport_mut().zoom = 40.0;

        // Glue Room 18.East (edge 1) <-> Room 22.West (edge 3)
        ed.glue_walls(
            WallRef {
                fp_id: id18.clone(),
                edge_index: 1,
            },
            WallRef {
                fp_id: id22.clone(),
                edge_index: 3,
            },
        )
        .unwrap();
        // Glue Room 22.North (edge 0) <-> Room 23.South (edge 2)
        ed.glue_walls(
            WallRef {
                fp_id: id22.clone(),
                edge_index: 0,
            },
            WallRef {
                fp_id: id23.clone(),
                edge_index: 2,
            },
        )
        .unwrap();
        // Glue Tri edge 0 (20,0)->(24,0) <-> Base Rect North (edge 0)
        ed.glue_walls(
            WallRef {
                fp_id: id_tri.clone(),
                edge_index: 0,
            },
            WallRef {
                fp_id: id_base.clone(),
                edge_index: 0,
            },
        )
        .unwrap();

        // Area-lock Room 22 (15.0 m²)
        ed.toggle_area_lock(&id22, true);
        let orig22 = ed.project.footprint(&id22).unwrap().geometry.clone();
        let orig23 = ed.project.footprint(&id23).unwrap().geometry.clone();
        let orig18 = ed.project.footprint(&id18).unwrap().geometry.clone();

        // 1. Select Room 22 (West + North glued, East + South FREE) and drag its UNGLUED East
        //    handle outward by +2.0 m -> MUST compensate smoothly via the free South wall while
        //    keeping BOTH West and North 100% glued and exact 15.0 m² area!
        ed.select_presence(&pr22_id, false);
        let h_e = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_e.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_e.pos.x + 2.0, h_e.pos.y));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "With East + South free, dragging East should compensate via South cleanly, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        assert!((ed.project.footprint(&id22).unwrap().geometry.area() - 15.0).abs() < AREA_EPS);
        // Verify BOTH glues (North on Room 23, West on Room 18) stayed 100% collinear!
        for g in &ed.project.glues {
            let ea = ed.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
            let eb = ed.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
            let (cross, dist) = crate::geometry::walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
            assert!(cross < 1e-6 && dist < 1e-6);
        }
        // Undo back to original 5x3 geometry so we can test 3-wall over-constrained blocking next!
        ed.undo();
        assert_eq!(ed.project.footprint(&id22).unwrap().geometry, orig22);

        // 2. Now glue Room 22's South wall too (3 walls glued: West, North, South -> only East free!).
        //    Dragging East now has NO free orthogonal compensator -> MUST block with warning!
        let r_south = Footprint::new(
            "Room South",
            ShapeGeometry::Rect {
                x: 6.0,
                y: 8.0,
                w: 5.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        let id_south = r_south.id.clone();
        ed.project.floors[0]
            .rooms
            .push(Presence::new(&id_south, PresenceRole::Occupied));
        ed.project.footprints.push(r_south);
        ed.glue_walls(
            WallRef {
                fp_id: id22.clone(),
                edge_index: 2,
            },
            WallRef {
                fp_id: id_south.clone(),
                edge_index: 0,
            },
        )
        .unwrap();

        ed.select_presence(&pr22_id, false);
        let h_e2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_e2.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_e2.pos.x + 2.0, h_e2.pos.y));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|w| w.contains("Locked area") && w.contains("Room 22")),
            "Expected locked-area glue conflict warning when 3 walls glued and dragging East, got {:?}",
            ed.glue_drag_warning
        );
        // Geometry MUST NOT have detached from Room 23 or Room 18!
        assert_eq!(ed.project.footprint(&id22).unwrap().geometry, orig22);
        assert_eq!(ed.project.footprint(&id23).unwrap().geometry, orig23);
        assert_eq!(ed.project.footprint(&id18).unwrap().geometry, orig18);
        ed.pointer_up();

        // 3. Drag Room 22's glued West handle -> BOTH North & South are glued, so MUST block!
        let h_w = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::W)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_w.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_w.pos.x - 1.0, h_w.pos.y - 1.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|w| w.contains("Locked area") && w.contains("Room 22")),
            "Expected warning dragging W when both N & S are glued, got {:?}",
            ed.glue_drag_warning
        );
        assert_eq!(ed.project.footprint(&id22).unwrap().geometry, orig22);
        ed.pointer_up();

        // Meanwhile dragging glued North pushes Room 23 and compensates via free East cleanly!
        let h_n = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::N)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_n.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_n.pos.x, h_n.pos.y - 0.5));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        assert!((ed.project.footprint(&id22).unwrap().geometry.area() - 15.0).abs() < AREA_EPS);
        for g in &ed.project.glues {
            let ea = ed.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
            let eb = ed.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
            let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
            assert!(cross < 1e-6 && dist < 1e-6);
        }
        ed.undo();
        assert_eq!(ed.project.footprint(&id22).unwrap().geometry, orig22);

        // 4. Inspector numeric edits:
        //    - Room 23 is glued ONLY on South (N, E, W are free!) -> `set_area_target` now grows
        //      ONLY its free walls to reach exact 24.0 m² without moving its glued South wall!
        //    - Room 22 is glued on West (which `RectX` directly shifts) -> MUST reject!
        //    - Room 18 is glued on East (which `RectW` directly shifts) -> MUST reject!
        assert!(ed.set_area_target(&id23, 24.0).is_ok());
        assert!((ed.project.footprint(&id23).unwrap().geometry.area() - 24.0).abs() < AREA_EPS);
        {
            let e23 = ed.project.footprint(&id23).unwrap().geometry.wall_edge(2).unwrap();
            let e22 = ed.project.footprint(&id22).unwrap().geometry.wall_edge(0).unwrap();
            let (cross, dist) = walls_collinearity_error(e23.0, e23.1, e22.0, e22.1).unwrap();
            assert!(cross < 1e-6 && dist < 1e-6, "Room 23 South wall must stay glued to Room 22 North");
        }
        ed.undo();
        assert_eq!(ed.project.footprint(&id23).unwrap().geometry, orig23);
        assert!(ed
            .apply_geometry_numeric(&id22, GeometryNumericEdit::RectX(9.0))
            .is_err());
        assert!(ed
            .apply_geometry_numeric(&id18, GeometryNumericEdit::RectW(9.0))
            .is_err());
        assert_eq!(ed.project.footprint(&id22).unwrap().geometry, orig22);
        assert_eq!(ed.project.footprint(&id23).unwrap().geometry, orig23);
        assert_eq!(ed.project.footprint(&id18).unwrap().geometry, orig18);

        // 5. Arrow-key nudge on Room 22 moves the ENTIRE glued cluster together, keeping all glues intact!
        ed.nudge_selection(1.0, 0.5);
        for g in &ed.project.glues {
            if g.a.fp_id == id22 || g.b.fp_id == id22 {
                let ea = ed
                    .project
                    .footprint(&g.a.fp_id)
                    .unwrap()
                    .geometry
                    .wall_edge(g.a.edge_index)
                    .unwrap();
                let eb = ed
                    .project
                    .footprint(&g.b.fp_id)
                    .unwrap()
                    .geometry
                    .wall_edge(g.b.edge_index)
                    .unwrap();
                let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
                assert!(cross < 1e-6 && dist < 1e-6, "Glue broke after nudge: cross={cross} dist={dist}");
            }
        }

        // 6. Dragging Triangle vertex 0 perpendicular to glued edge 0 projects onto the glued rail
        //    (so it NEVER tilts or breaks the glue!), and when area-locked it blocks with warning!
        ed.select_presence(&pr_tri_id, false);
        let orig_tri = ed.project.footprint(&id_tri).unwrap().geometry.clone();
        let hv0 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(0))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(hv0.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(hv0.pos.x, hv0.pos.y - 1.2));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.glue_drag_warning.is_none());
        // Pure perpendicular drag has zero component along the glued horizontal rail -> stays glued & unmoved!
        assert_eq!(ed.project.footprint(&id_tri).unwrap().geometry, orig_tri);
        ed.pointer_up();

        // Now area-lock Triangle: with its unglued apex v2 Unlocked, dragging v0 along the glued
        // rail smoothly compensates v2 while keeping edge 0 strictly glued & area exact!
        ed.toggle_area_lock(&id_tri, true);
        let tri_area = orig_tri.area();
        let (tx_along, ty_along) = ed.viewport().w2s(Vec2::new(hv0.pos.x - 1.5, hv0.pos.y - 0.8));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx_along), f64::from(ty_along), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        assert!((ed.project.footprint(&id_tri).unwrap().geometry.area() - tri_area).abs() < AREA_EPS);
        {
            let ea = ed.project.footprint(&id_tri).unwrap().geometry.wall_edge(0).unwrap();
            let eb = ed.project.footprint(&id_base).unwrap().geometry.wall_edge(0).unwrap();
            let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
            assert!(cross < 1e-6 && dist < 1e-6, "Tri base must stay glued during area compensation");
        }
        ed.undo();
        assert_eq!(ed.project.footprint(&id_tri).unwrap().geometry, orig_tri);

        // Now lock v1 AND apex v2 Fixed so NO free compensator exists -> dragging v0 along the
        // glued rail MUST block with a clear warning and leave the triangle untouched!
        ed.set_vertex_lock(&id_tri, 1, crate::model::VertexLock::Fixed);
        ed.set_vertex_lock(&id_tri, 2, crate::model::VertexLock::Fixed);
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx_along), f64::from(ty_along), &settings);
        assert!(
            ed.glue_drag_warning.is_some(),
            "Expected locked-area conflict on over-constrained glued triangle vertex"
        );
        assert_eq!(ed.project.footprint(&id_tri).unwrap().geometry, orig_tri);
        ed.pointer_up();
    }

    #[test]
    fn viewport_only_snapping_ignores_offscreen_rooms_and_edges() {
        use crate::geometry::SnapProvider;
        use crate::snap::{SnapKind, FREE_DRAW_SHOOT_SNAP_LINES};

        let mut proj = Project::new_empty("ViewportSnapTest");
        let fl_id = proj.floors[0].id.clone();

        // Viewport will cover world x = [0..20], y = [0..15] (800x600 px at zoom 40, pan 0,0).
        // 1. On-screen Rect: [1..5] x [1..4] (North wall y = 1 is fully on-screen!)
        let on_screen = Footprint::new(
            "Visible Room",
            ShapeGeometry::Rect {
                x: 1.0,
                y: 1.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        // 2. Completely off-screen Rect: [40..44] x [2.5..5.5] (North wall y = 2.5 would shoot right through [0..20]!)
        let off_rect = Footprint::new(
            "Offscreen Room",
            ShapeGeometry::Rect {
                x: 40.0,
                y: 2.5,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        // 3. Completely off-screen 45° Triangle: (30,30)->(34,34)->(30,34) (hypotenuse y = x passes through [0..20]!)
        let off_tri = Footprint::new(
            "Offscreen Tri",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(30.0, 30.0),
                    Vec2::new(34.0, 34.0),
                    Vec2::new(30.0, 34.0),
                ],
            },
        );
        // 4. Partially visible Rect: [14..26] x [6..12]
        //    - West wall x = 14 IS visible inside [0..20]
        //    - East wall x = 26 is OFF-screen!
        let partial = Footprint::new(
            "Half Room",
            ShapeGeometry::Rect {
                x: 14.0,
                y: 6.0,
                w: 12.0,
                h: 6.0,
                rotation: 0.0,
            },
        );
        // 5. Movable room on screen: [8..10] x [8..10]
        let mover = Footprint::new(
            "Mover",
            ShapeGeometry::Rect {
                x: 8.0,
                y: 8.0,
                w: 2.0,
                h: 2.0,
                rotation: 0.0,
            },
        );

        let mover_id = mover.id.clone();
        let pr_mover = Presence::new(&mover_id, PresenceRole::Occupied);
        let pr_mover_id = pr_mover.id.clone();
        for fp in [&on_screen, &off_rect, &off_tri, &partial] {
            proj.floors[0]
                .rooms
                .push(Presence::new(&fp.id, PresenceRole::Occupied));
        }
        proj.floors[0].rooms.push(pr_mover);
        proj.footprints
            .extend([on_screen, off_rect, off_tri, partial, mover]);

        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;
        ed.set_canvas_size(800.0, 600.0);

        let vis = ed.visible_world_rect().unwrap();
        assert!((vis.x - 0.0).abs() < 1e-9 && (vis.max_x() - 20.0).abs() < 1e-9);
        assert!((vis.y - 0.0).abs() < 1e-9 && (vis.max_y() - 15.0).abs() < 1e-9);

        let mut snap = SnapContext::build_with_viewport(
            &ed.project,
            &fl_id,
            std::slice::from_ref(&mover_id),
            true,
            false, // grid off to isolate geometry snap
            0.5,
            40.0,
            FREE_DRAW_SHOOT_SNAP_LINES,
            Some(vis),
        );

        // A. Off-screen Rect's y = 2.5 line MUST NOT snap inside the visible viewport!
        let q_off_y = snap.snap_point(Vec2::new(8.0, 2.54));
        assert!(
            q_off_y.dist(Vec2::new(8.0, 2.54)) < 1e-9,
            "Off-screen rect edge y=2.5 must NOT snap, got {q_off_y:?}"
        );
        assert!(snap.take_hits().is_empty());

        // B. Off-screen Triangle's 45° hypotenuse y = x MUST NOT snap inside the visible viewport!
        let q_off_tri = snap.snap_point(Vec2::new(7.0, 7.05));
        assert!(
            q_off_tri.dist(Vec2::new(7.0, 7.05)) < 1e-9,
            "Off-screen triangle hypotenuse y=x must NOT snap, got {q_off_tri:?}"
        );
        assert!(snap.take_hits().is_empty());

        // C. On-screen Rect's y = 1 North wall line DOES snap!
        let q_on_y = snap.snap_point(Vec2::new(8.0, 1.04));
        assert!(
            (q_on_y.y - 1.0).abs() < 1e-6,
            "On-screen rect edge y=1 must snap, got {q_on_y:?}"
        );
        assert!(!snap.take_hits().is_empty());

        // D. Half-visible room: visible West wall x = 14 DOES shoot a snap line,
        //    while its off-screen East wall x = 26 does NOT!
        let q_vis_west = snap.snap_point(Vec2::new(14.04, 13.5));
        assert!(
            (q_vis_west.x - 14.0).abs() < 1e-6,
            "Visible West wall x=14 of partially visible room must snap, got {q_vis_west:?}"
        );
        let _ = snap.take_hits();

        let q_off_east = snap.snap_point(Vec2::new(26.04, 13.5));
        assert!(
            q_off_east.dist(Vec2::new(26.04, 13.5)) < 1e-9,
            "Off-screen East wall x=26 of partially visible room must NOT snap, got {q_off_east:?}"
        );

        // E. Pan viewport so Off-Screen Triangle (30..34, 30..34) IS on screen -> hypotenuse snaps immediately!
        ed.viewport_mut().pan_x = -20.0 * 40.0; // world x in [20..40]
        ed.viewport_mut().pan_y = -20.0 * 40.0; // world y in [20..35]
        let vis2 = ed.visible_world_rect().unwrap();
        let mut snap2 = SnapContext::build_with_viewport(
            &ed.project,
            &fl_id,
            std::slice::from_ref(&mover_id),
            true,
            false,
            0.5,
            40.0,
            FREE_DRAW_SHOOT_SNAP_LINES,
            Some(vis2),
        );
        let q_now_vis = snap2.snap_point(Vec2::new(26.0, 26.05));
        assert!(
            (q_now_vis.x - q_now_vis.y).abs() < 1e-6,
            "Once panned onto screen, triangle hypotenuse y=x MUST snap, got {q_now_vis:?}"
        );
        assert!(snap2
            .take_hits()
            .iter()
            .any(|h| h.kind == SnapKind::AlignLine));

        // F. End-to-end EditorState drag test: pan back to [0..20, 0..15] and drag Mover near y = 2.54
        //    (off-screen room's y=2.5 line, bottom at 4.54 clear of on-screen y=4.0!) -> does NOT snap y;
        //    drag near y = 1.04 (on-screen room's y=1.0 line) -> DOES snap y to 1.0!
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        let settings = AppSettings {
            snap: true,
            grid: false,
            ..AppSettings::default()
        };
        ed.select_presence(&pr_mover_id, false);
        let (mx0, my0) = ed.viewport().w2s(Vec2::new(9.0, 9.0));
        // Move Mover top edge (orig y=8) to y = 2.54 -> delta_y = -5.46, with slight dx = 0.35 off-axis
        let (mx1, my1) = ed.viewport().w2s(Vec2::new(9.35, 3.54));
        ed.pointer_down(f64::from(mx0), f64::from(my0), false, false, &settings);
        ed.pointer_move(f64::from(mx1), f64::from(my1), &settings);
        assert!(
            ed.active_snaps.is_empty(),
            "Mover should NOT snap to off-screen room's y=2.5 line, got {:?}",
            ed.active_snaps
        );
        if let ShapeGeometry::Rect { y, .. } = ed.project.footprint(&mover_id).unwrap().geometry {
            assert!((y - 2.54).abs() < 1e-4, "Mover y must not pull to off-screen 2.5, got {y}");
        }
        // Now move Mover top edge to y = 1.04 (on-screen room's y=1 line!) -> delta_y = -6.96
        let (mx2, my2) = ed.viewport().w2s(Vec2::new(9.35, 2.04));
        ed.pointer_move(f64::from(mx2), f64::from(my2), &settings);
        assert!(
            !ed.active_snaps.is_empty(),
            "Mover SHOULD snap to on-screen room's y=1 line"
        );
        ed.pointer_up();
        if let ShapeGeometry::Rect { y, .. } = ed.project.footprint(&mover_id).unwrap().geometry {
            assert!((y - 1.0).abs() < 1e-6, "Expected Mover snapped to y=1.0, got {y}");
        }
    }

    #[test]
    fn glued_vertex_glides_smoothly_when_mouse_moves_parallel_on_triangle_and_freedraw() {
        use crate::geometry::walls_collinearity_error;
        use crate::model::WallRef;

        let mut proj = Project::new_empty("GluedVertexSlide");
        // Reproduce screenshot #1: 45°-sloped Triangle glued to a 45°-rotated Rectangle!
        // Triangle edge 0 runs along y = -x + 8 (from (2, 6) -> (8, 0)), direction (1/√2, -1/√2).
        let tri = Footprint::new(
            "Room 26",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(2.0, 6.0),
                    Vec2::new(8.0, 0.0),
                    Vec2::new(2.0, 3.0),
                ],
            },
        );
        // Free-Draw polygon glued on its horizontal bottom edge y = 10 to a Rect below it,
        // and also test a second glue on its vertical right edge x = 14 to test 2-wall pinning!
        let poly = Footprint::new(
            "Free Poly",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(10.0, 6.0),
                    Vec2::new(14.0, 6.0),
                    Vec2::new(14.0, 10.0),
                    Vec2::new(10.0, 10.0),
                ],
            },
        );
        let base_rect = Footprint::new(
            "Poly Base",
            ShapeGeometry::Rect {
                x: 10.0,
                y: 10.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let right_rect = Footprint::new(
            "Poly Right",
            ShapeGeometry::Rect {
                x: 14.0,
                y: 6.0,
                w: 3.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        // Partner 45°-rotated Rect touching Triangle edge 0 along y = -x + 8 (center at (5 + √2, 3 + √2))
        let s2 = std::f64::consts::FRAC_1_SQRT_2;
        let rect_w = 2.0 * std::f64::consts::SQRT_2; // edge along seam = 2√2 (from (4,4) to (6,2))
        let rect_h = 2.0 * std::f64::consts::SQRT_2;
        let rect_cx = 5.0 + rect_h * 0.5 * s2;
        let rect_cy = 3.0 + rect_h * 0.5 * s2;
        let rot_rect = Footprint::new(
            "Room 27",
            ShapeGeometry::Rect {
                x: rect_cx - rect_w * 0.5,
                y: rect_cy - rect_h * 0.5,
                w: rect_w,
                h: rect_h,
                rotation: -std::f64::consts::FRAC_PI_4,
            },
        );

        let tri_id = tri.id.clone();
        let rect_id = rot_rect.id.clone();
        let poly_id = poly.id.clone();
        let base_id = base_rect.id.clone();
        let right_id = right_rect.id.clone();
        let pr_tri = Presence::new(&tri_id, PresenceRole::Occupied);
        let pr_tri_id = pr_tri.id.clone();
        let pr_poly = Presence::new(&poly_id, PresenceRole::Occupied);
        let pr_poly_id = pr_poly.id.clone();
        proj.floors[0].rooms.extend([
            pr_tri,
            Presence::new(&rect_id, PresenceRole::Occupied),
            pr_poly,
            Presence::new(&base_id, PresenceRole::Occupied),
            Presence::new(&right_id, PresenceRole::Occupied),
        ]);
        proj.footprints
            .extend([tri, rot_rect, poly, base_rect, right_rect]);

        let settings = AppSettings {
            snap: true,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 100.0;
        ed.viewport_mut().pan_y = 100.0;
        ed.viewport_mut().zoom = 40.0;

        // Glue Room 26 edge 0 (2,6)->(8,0) <-> Room 27 North wall (edge 0, collinear along y = -x + 8)
        ed.glue_walls(
            WallRef {
                fp_id: tri_id.clone(),
                edge_index: 0,
            },
            WallRef {
                fp_id: rect_id.clone(),
                edge_index: 0,
            },
        )
        .unwrap();

        // 1. Grab Room 26's top-right vertex (8, 0) and drag mouse PARALLEL to the 45° glued wall
        //    while offset 3.0 m perpendicularly to the right! Vertex MUST slide smoothly along y = -x + 8!
        ed.select_presence(&pr_tri_id, false);
        let hv1 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(1))
            .unwrap();
        // Target on rail: (7.0, 1.0); offset mouse 3.0m perpendicularly (+3*s2, +3*s2) away from rail!
        let offset_mouse = Vec2::new(7.0 + 3.0 * s2, 1.0 + 3.0 * s2);
        let (sx, sy) = ed.viewport().w2s(hv1.pos);
        let (tx, ty) = ed.viewport().w2s(offset_mouse);
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "Parallel drag along glued triangle wall must NOT warn, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        if let ShapeGeometry::Tri { v } = ed.project.footprint(&tri_id).unwrap().geometry {
            assert!(
                v[1].dist(Vec2::new(7.0, 1.0)) < 1e-6,
                "Expected vertex to glide to (7.0, 1.0) on glued 45° rail, got {:?}",
                v[1]
            );
        }
        // Verify glue stayed 100% collinear!
        let ea = ed.project.footprint(&tri_id).unwrap().geometry.wall_edge(0).unwrap();
        let eb = ed.project.footprint(&rect_id).unwrap().geometry.wall_edge(0).unwrap();
        let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
        assert!(cross < 1e-6 && dist < 1e-6);

        // 2. Dragging close to Room 27's top corner (6, 2) while offset perpendicularly SNAPS to (6, 2)!
        let hv1_b = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(1))
            .unwrap();
        let near_corner_offset = Vec2::new(6.04 + 2.5 * s2, 1.96 + 2.5 * s2);
        let (sx, sy) = ed.viewport().w2s(hv1_b.pos);
        let (tx, ty) = ed.viewport().w2s(near_corner_offset);
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.pointer_up();
        if let ShapeGeometry::Tri { v } = ed.project.footprint(&tri_id).unwrap().geometry {
            assert!(
                v[1].dist(Vec2::new(6.0, 2.0)) < 1e-6,
                "Expected sliding vertex to snap directly onto glued partner's corner (6, 2), got {:?}",
                v[1]
            );
        }

        // 3. Free-Draw polygon: glue bottom edge (edge 2: (14,10)->(10,10)) to Poly Base North wall (edge 0).
        //    Enter vertex-edit mode and drag vertex 3 (10, 10) with mouse offset 2m ABOVE the wall -> glides to (8, 10)!
        ed.glue_walls(
            WallRef {
                fp_id: poly_id.clone(),
                edge_index: 2,
            },
            WallRef {
                fp_id: base_id.clone(),
                edge_index: 0,
            },
        )
        .unwrap();
        ed.select_presence(&pr_poly_id, false);
        assert!(ed.enter_poly_vertex_edit(&poly_id));
        let pv3 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(3))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(pv3.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(8.0, 8.0)); // 2m above y=10 rail!
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&poly_id).unwrap().geometry {
            assert!(
                pts[3].dist(Vec2::new(8.0, 10.0)) < 1e-6,
                "Expected Free-Draw vertex 3 to glide along y=10 to (8, 10), got {:?}",
                pts[3]
            );
        }

        // 4. Glue Free-Draw polygon's right edge (edge 1: (14,6)->(14,10)) to Poly Right West wall (edge 3).
        //    Now vertex 2 (14, 10) lies at the corner of TWO orthogonal glued walls -> pinned with warning!
        ed.glue_walls(
            WallRef {
                fp_id: poly_id.clone(),
                edge_index: 1,
            },
            WallRef {
                fp_id: right_id.clone(),
                edge_index: 3,
            },
        )
        .unwrap();
        let pv2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(2))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(pv2.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(15.5, 11.5));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|w| w.contains("pinned")),
            "Expected pinned warning for vertex on two orthogonal glued walls, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
    }

    #[test]
    fn l_room_twelve_vertex_midpoint_handles_and_double_glued_lower_wall_drag() {
        use crate::geometry::walls_collinearity_error;
        use crate::model::WallRef;

        // Reproduce screenshot #2: L-room (`Room 28`) glued TWICE (Inner vertical + Inner horizontal)
        // to Rectangle (`Room 29`) nested inside its notch. Dragging the lower (South) wall MUST
        // resize smoothly without breaking either inner glue!
        let mut proj = Project::new_empty("LRoomHandlesAndDoubleGlue");
        let l_room = Footprint::new(
            "Room 28",
            ShapeGeometry::L {
                x: 0.0,
                y: 0.0,
                w: 5.0,
                h: 5.0,
                leg_w: 2.0,
                leg_h: 2.0,
                rotation: 0.0,
            },
        );
        // Inner vertical wall: x = 2.0 (y = 0..3). Inner horizontal wall: y = 3.0 (x = 2..5).
        let notch_rect = Footprint::new(
            "Room 29",
            ShapeGeometry::Rect {
                x: 2.0,
                y: 0.0,
                w: 3.0,
                h: 3.0,
                rotation: 0.0,
            },
        );

        let l_id = l_room.id.clone();
        let r_id = notch_rect.id.clone();
        let pr_l = Presence::new(&l_id, PresenceRole::Occupied);
        let pr_l_id = pr_l.id.clone();
        proj.floors[0]
            .rooms
            .extend([pr_l, Presence::new(&r_id, PresenceRole::Occupied)]);
        proj.footprints.extend([l_room, notch_rect]);

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 120.0;
        ed.viewport_mut().zoom = 40.0;
        ed.select_presence(&pr_l_id, false);

        // 1. Verify ALL 12 handles (6 vertices + 6 edge midpoints) + Rotate + RoomLabel = 14 handles exist!
        let handles = ed.active_handles();
        assert_eq!(
            handles.len(),
            14,
            "L-room must expose 6 vertices + 6 midpoints + Rotate + RoomLabel"
        );
        for expected in [
            HandleId::N,
            HandleId::LInnerV,
            HandleId::LInnerH,
            HandleId::E,
            HandleId::S,
            HandleId::W,
            HandleId::NW,
            HandleId::LTopRight,
            HandleId::InnerNotch,
            HandleId::NE,
            HandleId::SE,
            HandleId::SW,
            HandleId::Rotate,
            HandleId::RoomLabel,
        ] {
            assert!(
                handles.iter().any(|h| h.id == expected),
                "Missing L-room handle {expected:?}"
            );
        }

        // 2. Glue BOTH inner walls of Room 28 to Room 29!
        ed.glue_walls(
            WallRef {
                fp_id: l_id.clone(),
                edge_index: 1, // Inner vertical wall (x = 2)
            },
            WallRef {
                fp_id: r_id.clone(),
                edge_index: 3, // Room 29 West wall (x = 2)
            },
        )
        .unwrap();
        ed.glue_walls(
            WallRef {
                fp_id: l_id.clone(),
                edge_index: 2, // Inner horizontal wall (y = 3)
            },
            WallRef {
                fp_id: r_id.clone(),
                edge_index: 2, // Room 29 South wall (y = 3)
            },
        )
        .unwrap();

        // 3. Drag Room 28's LOWER (South) wall downward from y = 5.0 to y = 7.0!
        //    MUST succeed with ZERO warning, keeping inner horizontal wall at y = 3.0 & inner vertical at x = 2.0!
        let orig_r29 = ed.project.footprint(&r_id).unwrap().geometry.clone();
        let h_s = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::S)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_s.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_s.pos.x, 7.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "Dragging lower wall of double-glued L-room must NOT fail, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        if let ShapeGeometry::L {
            y, h, leg_h, leg_w, ..
        } = ed.project.footprint(&l_id).unwrap().geometry
        {
            assert!((y - 0.0).abs() < 1e-6);
            assert!((h - 7.0).abs() < 1e-6, "Expected South wall at y=7.0, got h={h}");
            assert!((leg_h - 4.0).abs() < 1e-6, "Expected inner horizontal wall fixed at y=3.0 (leg_h=4.0), got {leg_h}");
            assert!((leg_w - 2.0).abs() < 1e-6);
        }
        assert_eq!(ed.project.footprint(&r_id).unwrap().geometry, orig_r29);

        // 4. Drag Room 28's WEST wall left from x = 0.0 to x = -1.5!
        //    Keeps inner vertical wall fixed at x = 2.0 (leg_w grows from 2.0 -> 3.5)!
        let h_w = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::W)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_w.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(-1.5, h_w.pos.y));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        if let ShapeGeometry::L { x, w, leg_w, .. } =
            ed.project.footprint(&l_id).unwrap().geometry
        {
            assert!((x - (-1.5)).abs() < 1e-6);
            assert!((w - 6.5).abs() < 1e-6);
            assert!((leg_w - 3.5).abs() < 1e-6, "Inner vertical wall must stay fixed at x=2.0");
        }

        // 5. Drag Room 28's Inner horizontal midpoint (`LInnerH`) up from y = 3.0 to y = 2.0 ->
        //    Room 29's glued South wall shrinks cleanly to y = 2.0 with ZERO broken glues!
        let h_ih = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::LInnerH)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_ih.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_ih.pos.x, 2.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        if let ShapeGeometry::Rect { y, h, .. } = ed.project.footprint(&r_id).unwrap().geometry {
            assert!((y + h - 2.0).abs() < 1e-6, "Expected Room 29 South wall coupled to y=2.0, got {}", y + h);
        }

        // Verify ALL glues remain 100% collinear!
        for g in &ed.project.glues {
            let ea = ed.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
            let eb = ed.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
            let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
            assert!(cross < 1e-6 && dist < 1e-6);
        }

        // 6. Verify ALL 12 handles preserve exact area under area lock at 30° rotation!
        let rot_l = ShapeGeometry::L {
            x: 1.0,
            y: 1.0,
            w: 6.0,
            h: 5.0,
            leg_w: 2.5,
            leg_h: 2.0,
            rotation: 30.0_f64.to_radians(),
        };
        let target = rot_l.area();
        let mut no_snap = NoSnap;
        for h in rot_l.handles(true, 40.0, false) {
            if h.id == HandleId::Rotate {
                continue;
            }
            let target_pt = Vec2::new(h.pos.x + 0.35, h.pos.y - 0.25);
            let res = ShapeGeometry::drag_handle(
                &rot_l,
                h.id,
                target_pt,
                h.pos,
                true,
                target,
                &mut no_snap,
            );
            assert!(res.geometry.is_valid(), "Rotated L handle {:?} produced invalid geometry", h.id);
            assert!(
                res.drift.is_none() && (res.geometry.area() - target).abs() < AREA_EPS,
                "Rotated L handle {:?} lost locked area: got {} vs {}",
                h.id,
                res.geometry.area(),
                target
            );
        }
    }

    #[test]
    fn triangle_initial_placement_responds_intuitively_to_all_four_drag_directions() {
        // 1. Standard top-left -> bottom-right drag produces upright `◣` (flat bottom at y=3, 90° at (0,3))!
        let dr = ShapeGeometry::draft_from_drag(
            ShapeKind::Tri,
            Vec2::new(0.0, 0.0),
            Vec2::new(4.0, 3.0),
        );
        assert!(dr.is_valid_draft());
        if let ShapeGeometry::Tri { v } = dr {
            assert_eq!(v, [Vec2::new(0.0, 3.0), Vec2::new(4.0, 3.0), Vec2::new(0.0, 0.0)]);
        }

        // 2. Top-right -> bottom-left drag produces upright `◢` (flat bottom at y=3, 90° at (4,3))!
        let dl = ShapeGeometry::draft_from_drag(
            ShapeKind::Tri,
            Vec2::new(4.0, 0.0),
            Vec2::new(0.0, 3.0),
        );
        assert!(dl.is_valid_draft());
        if let ShapeGeometry::Tri { v } = dl {
            assert_eq!(v, [Vec2::new(4.0, 3.0), Vec2::new(0.0, 3.0), Vec2::new(4.0, 0.0)]);
        }

        // 3. Bottom-left -> top-right drag produces `◤` (90° at top-left (0,0))!
        let ur = ShapeGeometry::draft_from_drag(
            ShapeKind::Tri,
            Vec2::new(0.0, 3.0),
            Vec2::new(4.0, 0.0),
        );
        assert!(ur.is_valid_draft());
        if let ShapeGeometry::Tri { v } = ur {
            assert_eq!(v, [Vec2::new(0.0, 0.0), Vec2::new(4.0, 0.0), Vec2::new(0.0, 3.0)]);
        }

        // 4. Bottom-right -> top-left drag produces `◥` (90° at top-right (4,0))!
        let ul = ShapeGeometry::draft_from_drag(
            ShapeKind::Tri,
            Vec2::new(4.0, 3.0),
            Vec2::new(0.0, 0.0),
        );
        assert!(ul.is_valid_draft());
        if let ShapeGeometry::Tri { v } = ul {
            assert_eq!(v, [Vec2::new(4.0, 0.0), Vec2::new(0.0, 0.0), Vec2::new(4.0, 3.0)]);
        }
    }

    #[test]
    fn corner_handle_glides_smoothly_along_free_wall_when_other_wall_is_locked_glued() {
        use crate::geometry::walls_collinearity_error;
        use crate::model::WallRef;

        // Reproduce the exact screenshot:
        // Room 28 (L-room, unlocked) double-glued on InnerV + InnerH to Room 29 (area-locked Rect).
        let mut proj = Project::new_empty("DoubleGluedLCornerSlide");
        let r28 = Footprint::new(
            "Room 28",
            ShapeGeometry::L {
                x: 0.0,
                y: 0.0,
                w: 6.0,
                h: 6.5,
                leg_w: 1.5,
                leg_h: 1.5,
                rotation: 0.0,
            },
        );
        // Inner vertical wall: x = 1.5, Inner horizontal wall: y = 5.0
        let r29 = Footprint::new(
            "Room 29",
            ShapeGeometry::Rect {
                x: 1.5,
                y: 2.8,
                w: 3.75,
                h: 2.2,
                rotation: 0.0,
            },
        );

        let id28 = r28.id.clone();
        let id29 = r29.id.clone();
        let pr28 = Presence::new(&id28, PresenceRole::Occupied);
        let pr28_id = pr28.id.clone();
        proj.floors[0]
            .rooms
            .extend([pr28, Presence::new(&id29, PresenceRole::Occupied)]);
        proj.footprints.extend([r28, r29]);

        let settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 140.0;
        ed.viewport_mut().zoom = 40.0;

        // Double-glue Room 28 <-> Room 29 and area-lock Room 29!
        ed.glue_walls(
            WallRef {
                fp_id: id28.clone(),
                edge_index: 1,
            },
            WallRef {
                fp_id: id29.clone(),
                edge_index: 3,
            },
        )
        .unwrap();
        ed.glue_walls(
            WallRef {
                fp_id: id28.clone(),
                edge_index: 2,
            },
            WallRef {
                fp_id: id29.clone(),
                edge_index: 2,
            },
        )
        .unwrap();
        ed.toggle_area_lock(&id29, true);
        let orig29_area = ed.project.footprint(&id29).unwrap().geometry.area();

        // 0. With ONLY West & South glued on Room 29 (North & East free, Edge Case 2):
        //    dragging Room 28's `LTopRight` right to x = 2.0 smoothly pushes Room 29's West wall
        //    while Room 29's FREE North wall rises to preserve exact locked area AND keeps BOTH glues intact!
        ed.select_presence(&pr28_id, false);
        let h_tr0 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::LTopRight)
            .unwrap();
        let (s0x, s0y) = ed.viewport().w2s(h_tr0.pos);
        let (t0x, t0y) = ed.viewport().w2s(Vec2::new(2.0, 0.0));
        ed.pointer_down(f64::from(s0x), f64::from(s0y), false, false, &settings);
        ed.pointer_move(f64::from(t0x), f64::from(t0y), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        if let ShapeGeometry::Rect { x, y, h, .. } = ed.project.footprint(&id29).unwrap().geometry {
            assert!((x - 2.0).abs() < 1e-6);
            assert!((y + h - 5.0).abs() < 1e-6, "Room 29 South must stay glued at y=5.0");
            assert!(y < 2.8, "Room 29 free North wall must rise to compensate area");
        }
        assert!((ed.project.footprint(&id29).unwrap().geometry.area() - orig29_area).abs() < AREA_EPS);
        // Undo step 0 and add North & East cap glues on Room 29 so BOTH axes are completely boxed in,
        // exercising the corner handle's smooth parallel-sliding fallback!
        ed.undo();
        let cap_n = Footprint::new(
            "North Cap",
            ShapeGeometry::Rect {
                x: 1.5,
                y: 0.8,
                w: 3.75,
                h: 2.0,
                rotation: 0.0,
            },
        );
        let cap_e = Footprint::new(
            "East Cap",
            ShapeGeometry::Rect {
                x: 5.25,
                y: 2.8,
                w: 2.0,
                h: 2.2,
                rotation: 0.0,
            },
        );
        let id_cn = cap_n.id.clone();
        let id_ce = cap_e.id.clone();
        ed.project.floors[0].rooms.extend([
            Presence::new(&id_cn, PresenceRole::Occupied),
            Presence::new(&id_ce, PresenceRole::Occupied),
        ]);
        ed.project.footprints.extend([cap_n, cap_e]);
        ed.glue_walls(
            WallRef { fp_id: id29.clone(), edge_index: 0 },
            WallRef { fp_id: id_cn, edge_index: 2 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id29.clone(), edge_index: 1 },
            WallRef { fp_id: id_ce, edge_index: 3 },
        )
        .unwrap();
        let orig29 = ed.project.footprint(&id29).unwrap().geometry.clone();

        ed.select_presence(&pr28_id, false);

        // 1. Grab Room 28's `LTopRight` corner (1.5, 0.0) and drag UP-RIGHT to (3.5, -1.5)
        //    (2.0 m to the right of the frozen vertical wall!).
        //    MUST slide North smoothly to y = -1.5 with ZERO warning and keep InnerV glued at x = 1.5!
        let h_tr = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::LTopRight)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_tr.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(3.5, -1.5));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "LTopRight parallel slide upward-right must NOT warn, got {:?}",
            ed.glue_drag_warning
        );
        // Wiggling further right while keeping Y = -1.5 must STILL not flicker a warning!
        let (tx2, ty2) = ed.viewport().w2s(Vec2::new(4.1, -1.5));
        ed.pointer_move(f64::from(tx2), f64::from(ty2), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        if let ShapeGeometry::L {
            x, y, h, leg_w, leg_h, ..
        } = ed.project.footprint(&id28).unwrap().geometry
        {
            assert!((y - (-1.5)).abs() < 1e-6, "Expected North wall slid to y=-1.5, got {y}");
            assert!((x + leg_w - 1.5).abs() < 1e-6, "InnerV must stay strictly glued at x=1.5");
            assert!((y + h - leg_h - 5.0).abs() < 1e-6, "InnerH must stay strictly glued at y=5.0");
        }
        assert_eq!(ed.project.footprint(&id29).unwrap().geometry, orig29);

        // 2. Grab Room 28's `NE` corner (6.0, 5.0) and drag RIGHT-UP to (8.0, 3.0)
        //    (2.0 m above the frozen horizontal wall!).
        //    MUST slide East smoothly to x = 8.0 with ZERO warning and keep InnerH glued at y = 5.0!
        let h_ne = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::NE)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_ne.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(8.0, 3.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "NE parallel slide right-up must NOT warn, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        if let ShapeGeometry::L { x, w, y, h, leg_h, .. } =
            ed.project.footprint(&id28).unwrap().geometry
        {
            assert!((x + w - 8.0).abs() < 1e-6, "Expected East wall slid to x=8.0, got {}", x + w);
            assert!((y + h - leg_h - 5.0).abs() < 1e-6, "InnerH must stay strictly glued at y=5.0");
        }

        // 3. Pushing `LTopRight` PURELY horizontally right (no vertical movement!) MUST still show warning!
        let h_tr2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::LTopRight)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_tr2.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_tr2.pos.x + 2.0, h_tr2.pos.y));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|w| w.contains("Locked area") && w.contains("Room 29")),
            "Pure push into locked glued wall must warn, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();

        // 4. Dragging `InnerNotch` (BOTH incident walls blocked by locked Room 29!) MUST warn!
        let h_in = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::InnerNotch)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_in.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_in.pos.x + 1.5, h_in.pos.y - 1.5));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|w| w.contains("Locked area") && w.contains("Room 29")),
            "InnerNotch with both walls blocked must warn, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();

        // Verify ALL glues stayed 100% collinear!
        for g in &ed.project.glues {
            let ea = ed.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
            let eb = ed.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
            let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
            assert!(cross < 1e-6 && dist < 1e-6);
        }
    }

    #[test]
    fn copy_paste_rooms_and_annotations_ghost_outline_and_snapping() {
        use crate::editor::ClipboardContent;
        use crate::model::{Annotation, AnnotationKind, ArrowEnd, LeaderTextAttachment, WallRef};

        let mut proj = Project::new_empty("CopyPasteTest");
        let fp_a = Footprint::new(
            "Room A",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let fp_b = Footprint::new(
            "Room B",
            ShapeGeometry::Rect {
                x: 4.0,
                y: 0.0,
                w: 3.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        // Target anchor room whose top-left corner sits at (10.0, 8.0)
        let fp_c = Footprint::new(
            "Target",
            ShapeGeometry::Rect {
                x: 10.0,
                y: 8.0,
                w: 5.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let id_a = fp_a.id.clone();
        let id_b = fp_b.id.clone();
        let id_c = fp_c.id.clone();
        let pr_a = Presence::new(&id_a, PresenceRole::Occupied);
        let pr_b = Presence::new(&id_b, PresenceRole::Occupied);
        let pr_c = Presence::new(&id_c, PresenceRole::Occupied);
        let pr_a_id = pr_a.id.clone();
        let pr_b_id = pr_b.id.clone();
        proj.floors[0].rooms.extend([pr_a, pr_b, pr_c]);
        proj.footprints.extend([fp_a, fp_b, fp_c]);

        let settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            show_annotations: true,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.set_canvas_size(1200.0, 900.0);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 120.0;
        ed.viewport_mut().zoom = 35.0;

        // Glue Room A East (edge 1) <-> Room B West (edge 3)
        ed.glue_walls(
            WallRef {
                fp_id: id_a.clone(),
                edge_index: 1,
            },
            WallRef {
                fp_id: id_b.clone(),
                edge_index: 3,
            },
        )
        .unwrap();

        // 1. Copy multi-selection (Room A + Room B) -> bbox is (0,0)-(7,3), bottom-left = (0,3)
        ed.select_presence(&pr_a_id, false);
        ed.select_presence(&pr_b_id, true);
        let copy_toast = ed.copy_selection();
        assert!(copy_toast.is_some());
        match ed.clipboard.as_ref().unwrap() {
            ClipboardContent::Rooms {
                items,
                internal_glues,
                bbox,
            } => {
                assert_eq!(items.len(), 2);
                assert_eq!(internal_glues.len(), 1);
                assert!((bbox.x - 0.0).abs() < 1e-6);
                assert!((bbox.max_y() - 3.0).abs() < 1e-6);
            }
            _ => panic!("Expected Rooms in clipboard"),
        }

        // 2. Begin paste & move cursor near Target corner (10.0, 8.0) -> ONLY bottom-left anchor snaps!
        assert!(ed.begin_paste(&settings).is_none());
        assert!(ed.paste_preview.is_some());
        let (sx, sy) = ed.viewport().w2s(Vec2::new(10.06, 7.95));
        ed.pointer_move(f64::from(sx), f64::from(sy), &settings);
        let anchor = ed.paste_preview.as_ref().unwrap().anchor;
        assert!(
            anchor.dist(Vec2::new(10.0, 8.0)) < 1e-6,
            "Paste bottom-left anchor must snap onto (10, 8), got {anchor:?}"
        );

        // Left-click commits paste!
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        assert!(ed.paste_preview.is_none());
        assert_eq!(ed.project.footprints.len(), 5);
        assert_eq!(ed.selection.len(), 2);
        // Internal glue between pasted Room A & Room B MUST be preserved (total glues = 2)
        assert_eq!(ed.project.glues.len(), 2);

        // Verify combined bottom-left of pasted rooms sits cleanly at (10.0, 8.0)
        let pasted_fps = ed.selected_footprint_ids();
        let mut min_x = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for pid in &pasted_fps {
            let b = ed.project.footprint(pid).unwrap().geometry.bbox();
            min_x = min_x.min(b.x);
            max_y = max_y.max(b.max_y());
        }
        assert!((min_x - 10.0).abs() < 1e-6 && (max_y - 8.0).abs() < 1e-6);

        // Single undo reverts the pasted pair + recreated glue cleanly!
        assert!(ed.undo().is_some());
        assert_eq!(ed.project.footprints.len(), 3);
        assert_eq!(ed.project.glues.len(), 1);

        // Cancel paste via Esc leaves project unchanged
        ed.begin_paste(&settings);
        assert!(ed.cancel_paste());
        assert!(ed.paste_preview.is_none());
        assert_eq!(ed.project.footprints.len(), 3);

        // 3. Cross-floor paste onto a new empty floor
        ed.add_floor();
        assert_eq!(ed.active_floor().unwrap().rooms.len(), 0);
        ed.begin_paste(&settings);
        let (fx, fy) = ed.viewport().w2s(Vec2::new(2.0, 5.0));
        ed.pointer_move(f64::from(fx), f64::from(fy), &settings);
        ed.pointer_down(f64::from(fx), f64::from(fy), false, false, &settings);
        assert_eq!(ed.active_floor().unwrap().rooms.len(), 2);

        // 4. Annotations: excluded from marquee box-select AND pasted with ZERO snapping!
        let fl_id = ed.project.floors[0].id.clone();
        ed.switch_floor(&fl_id);
        let ann_line = Annotation::new(
            "#DC2626",
            2.0,
            AnnotationKind::Line {
                pts: vec![Vec2::new(1.0, 10.0), Vec2::new(3.0, 12.0)],
                start_arrow: ArrowEnd::None,
                end_arrow: ArrowEnd::FilledArrow,
                dashed: false,
            },
        );
        let ann_text = Annotation::new(
            "#DC2626",
            2.0,
            AnnotationKind::Text {
                pos: Vec2::new(2.0, 11.0),
                content: "Note A".into(),
                font_size: 14.0,
                bold: false,
                has_leader: true,
                leader_tip: Some(Vec2::new(1.0, 11.5)),
                leader_arrow: ArrowEnd::FilledArrow,
                leader_attach: None,
                leader_gap: 8.0,
                leader_text_attach: LeaderTextAttachment::Middle,
            },
        );
        let line_id = ann_line.id.clone();
        let text_id = ann_text.id.clone();
        ed.project.floors[0].annotations.extend([ann_line, ann_text]);

        // Box-select over (0, 9) -> (5, 13): MUST NOT select annotations!
        ed.clear_selection();
        let (m0x, m0y) = ed.viewport().w2s(Vec2::new(0.0, 9.0));
        let (m1x, m1y) = ed.viewport().w2s(Vec2::new(5.0, 13.0));
        ed.pointer_down(f64::from(m0x), f64::from(m0y), false, false, &settings);
        ed.pointer_move(f64::from(m1x), f64::from(m1y), &settings);
        ed.pointer_up();
        assert!(
            ed.selected_annotations.is_empty(),
            "Box-select must keep annotations out of selection"
        );

        // Select both annotations -> copy -> paste right beside Target corner (10.0, 8.0) at off-grid (10.07, 7.94)
        ed.select_annotation(&line_id);
        ed.selected_annotations.push(text_id.clone());
        assert_eq!(ed.selected_annotations.len(), 2);
        ed.copy_selection();
        assert!(matches!(
            ed.clipboard,
            Some(ClipboardContent::Annotations { .. })
        ));
        ed.begin_paste(&settings);
        let off_grid = Vec2::new(10.07, 7.94);
        let (px, py) = ed.viewport().w2s(off_grid);
        ed.pointer_move(f64::from(px), f64::from(py), &settings);
        let annot_anchor = ed.paste_preview.as_ref().unwrap().anchor;
        assert!(
            annot_anchor.dist(off_grid) < 1e-4,
            "Pasting annotations must NEVER snap: expected {off_grid:?}, got {annot_anchor:?}"
        );
        assert!(ed.active_snaps.is_empty());

        ed.pointer_down(f64::from(px), f64::from(py), false, false, &settings);
        assert_eq!(ed.project.floors[0].annotations.len(), 4);
        assert_eq!(ed.selected_annotations.len(), 2);
    }

    #[test]
    fn draggable_room_label_clamped_inside_room_reset_and_exports() {
        use crate::export::{render_pdf, render_svg, ExportOptions};

        let mut proj = Project::new_empty("LabelDragTest");
        // L-room with concave notch at top-right: x=0..6, y=0..6, leg_w=2, leg_h=2
        // Empty notch is x in (2..6), y in (0..4).
        let l_fp = Footprint::new(
            "Living",
            ShapeGeometry::L {
                x: 0.0,
                y: 0.0,
                w: 6.0,
                h: 6.0,
                leg_w: 2.0,
                leg_h: 2.0,
                rotation: 0.0,
            },
        );
        let r_fp = Footprint::new(
            "Studio",
            ShapeGeometry::Rect {
                x: 10.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 30.0_f64.to_radians(),
            },
        );
        let c_fp = Footprint::new(
            "Nook",
            ShapeGeometry::Circle {
                cx: 20.0,
                cy: 2.0,
                r: 2.0,
            },
        );
        let l_id = l_fp.id.clone();
        let r_id = r_fp.id.clone();
        let c_id = c_fp.id.clone();
        let pr_l = Presence::new(&l_id, PresenceRole::Occupied);
        let pr_r = Presence::new(&r_id, PresenceRole::Occupied);
        let pr_c = Presence::new(&c_id, PresenceRole::Occupied);
        let pr_l_id = pr_l.id.clone();
        let pr_r_id = pr_r.id.clone();
        proj.floors[0].rooms.extend([pr_l, pr_r, pr_c]);
        proj.footprints.extend([l_fp, r_fp, c_fp]);

        // Verify clamp_point_inside directly on Circle & L-room notch
        let c_clamped = proj
            .footprint(&c_id)
            .unwrap()
            .geometry
            .clamp_point_inside(Vec2::new(26.0, 2.0));
        assert!(
            c_clamped.dist(Vec2::new(20.0, 2.0)) <= 2.0,
            "Circle label must clamp inside radius, got {c_clamped:?}"
        );
        let notch_clamped = proj
            .footprint(&l_id)
            .unwrap()
            .geometry
            .clamp_point_inside(Vec2::new(4.5, 1.5));
        assert!(
            proj.footprint(&l_id)
                .unwrap()
                .geometry
                .hit_test(notch_clamped, 1e-4),
            "Point pulled into L-room notch must clamp strictly inside L-room, got {notch_clamped:?}"
        );

        let settings = AppSettings::default();
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 120.0;
        ed.viewport_mut().zoom = 40.0;

        // Drag L-room label handle far outside toward the notch & outer right!
        ed.select_presence(&pr_l_id, false);
        let h_lbl = ed
            .active_handles_scaled(&settings)
            .into_iter()
            .find(|h| h.id == HandleId::RoomLabel)
            .expect("Selected room with visible label must expose RoomLabel handle");
        let (sx, sy) = ed.viewport().w2s(h_lbl.pos);
        // Drag +3.5m right, -2.0m up (way into empty notch / outside)
        let (tx, ty) = ed
            .viewport()
            .w2s(Vec2::new(h_lbl.pos.x + 3.5, h_lbl.pos.y - 2.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.pointer_up();

        let l_after = ed.project.footprint(&l_id).unwrap();
        assert!(l_after.label_offset.is_some());
        let custom_anchor = l_after.label_anchor();
        assert!(
            l_after.geometry.hit_test(custom_anchor, 1e-4),
            "Dragged label anchor {custom_anchor:?} must remain strictly inside L-room"
        );
        assert!(
            custom_anchor.dist(l_after.geometry.center()) > 0.2,
            "Dragged label should have moved from auto center"
        );

        // Drag rotated Rect's label slightly inside, then move the Rect -> label follows room!
        ed.select_presence(&pr_r_id, false);
        let orig_r_anchor = ed.project.footprint(&r_id).unwrap().label_anchor();
        let h_r = ed
            .active_handles_scaled(&settings)
            .into_iter()
            .find(|h| h.id == HandleId::RoomLabel)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_r.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_r.pos.x + 0.6, h_r.pos.y + 0.3));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.pointer_up();
        let dragged_r_anchor = ed.project.footprint(&r_id).unwrap().label_anchor();
        assert!(dragged_r_anchor.dist(orig_r_anchor) > 0.3);
        ed.nudge_selection(2.0, 1.5);
        let moved_r_anchor = ed.project.footprint(&r_id).unwrap().label_anchor();
        assert!(
            moved_r_anchor.dist(Vec2::new(dragged_r_anchor.x + 2.0, dragged_r_anchor.y + 1.5))
                < 1e-4,
            "Custom room label offset must translate with the room"
        );

        // Exports render without error and reflect custom label position
        let fl_id = ed.active_floor_id.clone();
        let opts = ExportOptions::default();
        let svg_custom = render_svg(&ed.project, &fl_id, &settings, &opts).unwrap();
        let pdf_bytes = render_pdf(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-"));

        // Reset label position restores automatic center & changes SVG output
        assert!(ed.reset_room_label_position(&l_id));
        let l_reset = ed.project.footprint(&l_id).unwrap();
        assert!(l_reset.label_offset.is_none());
        assert!(l_reset.label_anchor().dist(l_reset.geometry.center()) < 1e-9);
        let svg_reset = render_svg(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert_ne!(
            svg_custom, svg_reset,
            "SVG export must reflect moved vs reset room label positions"
        );
        // Reset is undoable!
        assert!(ed.undo().is_some());
        assert!(ed.project.footprint(&l_id).unwrap().label_offset.is_some());
    }

    #[test]
    fn multiline_text_leader_spacing_vertical_attachment_and_legacy_compat() {
        use crate::export::{render_pdf, render_svg, ExportOptions};
        use crate::geometry::{compute_leader_elbow_box, multiline_text_metrics, text_lines};
        use crate::model::{
            Annotation, AnnotationKind, LeaderTextAttachment, DEFAULT_LEADER_GAP_PX,
        };

        let proj = Project::new_empty("MultilineTextTest");
        let settings = AppSettings::default();
        let mut ed = EditorState::open(proj);
        ed.annot_config.text_has_leader = true;
        ed.annot_config.text_leader_gap = 6.0;
        ed.annot_config.text_leader_text_attach = LeaderTextAttachment::Middle;

        // Add multiline text (with trailing newline as emitted by Iced text_editor::Content::text())
        let id = ed
            .add_text_annotation(Vec2::new(4.0, 4.0), "Line 1\nSecond wider line\nLine 3\n")
            .expect("Multiline text should be created");
        if let AnnotationKind::Text {
            content,
            leader_gap,
            leader_text_attach,
            ..
        } = &ed.selected_annotation().unwrap().kind
        {
            assert_eq!(content, "Line 1\nSecond wider line\nLine 3");
            assert_eq!(text_lines(content).len(), 3);
            assert!((*leader_gap - 6.0).abs() < 1e-6);
            assert_eq!(*leader_text_attach, LeaderTextAttachment::Middle);
        } else {
            panic!("Expected Text annotation");
        }

        // Update leader spacing & vertical attachment
        ed.set_selected_annotations_text_leader_gap(24.0);
        ed.set_selected_annotations_text_leader_attach(LeaderTextAttachment::Top);
        if let AnnotationKind::Text {
            leader_gap,
            leader_text_attach,
            ..
        } = &ed.selected_annotation().unwrap().kind
        {
            assert!((*leader_gap - 24.0).abs() < 1e-6);
            assert_eq!(*leader_text_attach, LeaderTextAttachment::Top);
        }

        // Verify compute_leader_elbow_box spacing & Top < Middle < Bottom attachment Y
        let tip = (20.0, 160.0);
        let text_center = (240.0, 160.0);
        let m_top = multiline_text_metrics(
            "Line 1\nSecond wider line\nLine 3",
            14.0,
            false,
            LeaderTextAttachment::Top,
        );
        let m_mid = multiline_text_metrics(
            "Line 1\nSecond wider line\nLine 3",
            14.0,
            false,
            LeaderTextAttachment::Middle,
        );
        let m_bot = multiline_text_metrics(
            "Line 1\nSecond wider line\nLine 3",
            14.0,
            false,
            LeaderTextAttachment::Bottom,
        );
        let (start_top_0, _, _) = compute_leader_elbow_box(
            text_center,
            m_top.attach_half_w,
            m_top.half_h,
            m_top.attach_dy,
            tip,
            16.0,
            0.0,
        );
        let (start_top_6, el_top_6, _) = compute_leader_elbow_box(
            text_center,
            m_top.attach_half_w,
            m_top.half_h,
            m_top.attach_dy,
            tip,
            16.0,
            6.0,
        );
        let (start_top_24, el_top_24, _) = compute_leader_elbow_box(
            text_center,
            m_top.attach_half_w,
            m_top.half_h,
            m_top.attach_dy,
            tip,
            16.0,
            24.0,
        );
        let (start_mid, _, _) = compute_leader_elbow_box(
            text_center,
            m_mid.attach_half_w,
            m_mid.half_h,
            m_mid.attach_dy,
            tip,
            16.0,
            6.0,
        );
        let (start_bot, _, _) = compute_leader_elbow_box(
            text_center,
            m_bot.attach_half_w,
            m_bot.half_h,
            m_bot.attach_dy,
            tip,
            16.0,
            6.0,
        );
        // Spacing = 0 touches the Top line directly (closer than wider Middle line!)
        assert!((start_top_0.0 - (text_center.0 - m_top.attach_half_w)).abs() < 1e-9);
        assert!(
            m_top.attach_half_w < m_mid.attach_half_w,
            "Short top line attachment should touch line 1 directly rather than widest block edge"
        );
        assert!(
            start_top_24.0 < start_top_6.0 - 15.0 && el_top_24.unwrap().0 < el_top_6.unwrap().0 - 15.0,
            "Larger leader spacing (24px vs 6px) must pull start & elbow further away from text box"
        );
        assert!(
            start_top_6.1 < start_mid.1 && start_mid.1 < start_bot.1,
            "Vertical attachment must align Top ({}) < Middle ({}) < Bottom ({})",
            start_top_6.1,
            start_mid.1,
            start_bot.1
        );

        // Verify multiline hit-testing hits top & bottom lines of the text box
        let an = ed.selected_annotation().unwrap();
        let fl_id = ed.active_floor_id.clone();
        let zoom = 40.0;
        assert!(an.hit_test_in_project(&ed.project, &fl_id, Vec2::new(4.0, 3.65), 0.1, zoom, 1.0));
        assert!(an.hit_test_in_project(&ed.project, &fl_id, Vec2::new(4.0, 4.35), 0.1, zoom, 1.0));

        // Verify SVG & PDF exports contain all 3 lines and render cleanly
        let opts = ExportOptions::default();
        let svg = render_svg(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(svg.contains("Line 1") && svg.contains("Second wider line") && svg.contains("Line 3"));
        let pdf = render_pdf(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));

        // Verify update_annotation_text keeps newlines and trims trailing newline
        ed.update_annotation_text(&id, "Alpha\nBeta\n");
        if let AnnotationKind::Text { content, .. } = &ed.selected_annotation().unwrap().kind {
            assert_eq!(content, "Alpha\nBeta");
        }

        // Verify legacy JSON without leader_gap, leader_text_attach, or Footprint.label_offset deserializes cleanly!
        let legacy_annot_json = r##"{
            "id": "ann_old",
            "kind": {
                "type": "text",
                "pos": { "x": 1.0, "y": 2.0 },
                "content": "Legacy",
                "font_size": 14.0,
                "bold": false
            },
            "color": "#DC2626",
            "stroke_width": 2.0
        }"##;
        let parsed_ann: Annotation = serde_json::from_str(legacy_annot_json).unwrap();
        match parsed_ann.kind {
            AnnotationKind::Text {
                leader_gap,
                leader_text_attach,
                ..
            } => {
                assert!((leader_gap - DEFAULT_LEADER_GAP_PX).abs() < 1e-6);
                assert_eq!(leader_text_attach, LeaderTextAttachment::Middle);
            }
            _ => panic!("Expected Text"),
        }

        let legacy_fp_json = r##"{
            "id": "fp_old",
            "label": "Old Room",
            "geometry": { "type": "rect", "x": 0.0, "y": 0.0, "w": 4.0, "h": 3.0 },
            "category_id": null,
            "fill": null,
            "area_lock": false,
            "area_target": null,
            "show_label": true,
            "show_dims": true
        }"##;
        let parsed_fp: Footprint = serde_json::from_str(legacy_fp_json).unwrap();
        assert!(parsed_fp.label_offset.is_none());
        assert!(parsed_fp.show_area);
    }

    #[test]
    fn collapse_history_since_batches_inspector_apply_into_single_undo() {
        let mut proj = Project::new_empty("BatchApplyTest");
        let fp = Footprint::new(
            "Kitchen",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let fp_id = fp.id.clone();
        proj.floors[0]
            .rooms
            .push(Presence::new(&fp_id, PresenceRole::Occupied));
        proj.footprints.push(fp);

        let mut ed = EditorState::open(proj);
        let before = ed.project.clone();
        let before_fl = ed.active_floor_id.clone();
        let prev_undo = ed.history.undo_len();

        // Simulate staged Properties panel Apply committing 4 edits in one batch:
        ed.rename_footprint(&fp_id, "Dining");
        ed.apply_geometry_numeric(&fp_id, GeometryNumericEdit::RectW(5.5))
            .unwrap();
        ed.apply_geometry_numeric(&fp_id, GeometryNumericEdit::RectH(4.2))
            .unwrap();
        ed.set_footprint_annotations(&fp_id, Some(true), Some(false), Some(true));
        ed.collapse_history_since(before, before_fl, prev_undo);

        assert_eq!(ed.history.undo_len(), prev_undo + 1);
        let mutated = ed.project.footprint(&fp_id).unwrap();
        assert_eq!(mutated.label, "Dining");
        assert!(!mutated.show_dims);

        // One single Undo must restore ALL 4 properties atomically!
        assert!(ed.undo().is_some());
        let restored = ed.project.footprint(&fp_id).unwrap();
        assert_eq!(restored.label, "Kitchen");
        assert!(restored.show_dims);
        if let ShapeGeometry::Rect { w, h, .. } = restored.geometry {
            assert!((w - 4.0).abs() < 1e-6 && (h - 3.0).abs() < 1e-6);
        }
    }

    #[test]
    fn detail_line_n_click_esc_finish_vertex_drag_insert_remove_and_legacy_json() {
        use crate::editor::AnnotHandle;
        use crate::export::{render_pdf, render_svg, ExportOptions};
        use crate::model::{Annotation, AnnotationKind, ArrowEnd};

        let proj = Project::new_empty("DetailLineTest");
        let fl_id = proj.floors[0].id.clone();
        let settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            show_annotations: true,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 100.0;
        ed.viewport_mut().pan_y = 100.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Place 4 clicks with Tool::AnnotLine (no snapping!), undo 1 click with Ctrl+Z,
        //    add a 4th click elsewhere, move cursor further, then press Esc -> finishes at last click!
        ed.set_tool(Tool::AnnotLine);
        ed.annot_config.start_arrow = ArrowEnd::Dot;
        ed.annot_config.end_arrow = ArrowEnd::FilledArrow;
        let clicks = [
            Vec2::new(1.13, 1.27),
            Vec2::new(4.19, 1.31),
            Vec2::new(4.23, 3.77),
            Vec2::new(8.0, 8.0), // will be popped via Ctrl+Z
        ];
        for pt in clicks {
            let (sx, sy) = ed.viewport().w2s(pt);
            ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
            ed.pointer_up();
        }
        assert_eq!(ed.annot_line_draft.as_ref().unwrap().pts.len(), 4);

        // Ctrl+Z pops the 4th vertex while sketching
        assert!(ed.undo().is_some());
        assert_eq!(ed.annot_line_draft.as_ref().unwrap().pts.len(), 3);

        // Place new 4th click at (6.61, 3.83), then move cursor to (9.0, 5.0) WITHOUT clicking
        let p3 = Vec2::new(6.61, 3.83);
        let (sx3, sy3) = ed.viewport().w2s(p3);
        ed.pointer_down(f64::from(sx3), f64::from(sy3), false, false, &settings);
        ed.pointer_up();
        let (mx, my) = ed.viewport().w2s(Vec2::new(9.0, 5.0));
        ed.pointer_move(f64::from(mx), f64::from(my), &settings);

        // Esc finishes right at p3 (6.61, 3.83), NOT at hovered (9.0, 5.0)!
        assert!(ed.finish_annot_line().is_some());
        assert!(ed.annot_line_draft.is_none());
        assert_eq!(ed.project.floor(&fl_id).unwrap().annotations.len(), 1);
        let line_id = ed.project.floor(&fl_id).unwrap().annotations[0].id.clone();
        if let AnnotationKind::Line { pts, .. } = &ed.project.floor(&fl_id).unwrap().annotations[0].kind {
            assert_eq!(pts.len(), 4);
            assert!(pts[0].dist(Vec2::new(1.13, 1.27)) < 1e-4);
            assert!(pts[3].dist(p3) < 1e-4);
        } else {
            panic!("Expected Line annotation");
        }

        // Single-click + Esc cancels cleanly without creating a degenerate annotation
        let (sx_s, sy_s) = ed.viewport().w2s(Vec2::new(2.0, 6.0));
        ed.pointer_down(f64::from(sx_s), f64::from(sy_s), false, false, &settings);
        ed.pointer_up();
        assert!(ed.finish_annot_line().is_some());
        assert_eq!(ed.project.floor(&fl_id).unwrap().annotations.len(), 1);

        // 2. Switch to Select, click on the line -> all 4 vertex handles appear and can be dragged!
        ed.set_tool(Tool::Select);
        let (hit_x, hit_y) = ed.viewport().w2s(Vec2::new(2.6, 1.29));
        ed.pointer_down(f64::from(hit_x), f64::from(hit_y), false, false, &settings);
        ed.pointer_up();
        assert_eq!(ed.selected_annotations, vec![line_id.clone()]);
        let handles = ed.active_annot_handles();
        assert_eq!(handles.len(), 4);
        assert_eq!(handles[1].0, AnnotHandle::LineVertex(1));

        // Drag interior vertex #1 from (4.19, 1.31) -> (3.5, 0.4)
        let (v1x, v1y) = ed.viewport().w2s(handles[1].1);
        let (t1x, t1y) = ed.viewport().w2s(Vec2::new(3.5, 0.4));
        ed.pointer_down(f64::from(v1x), f64::from(v1y), false, false, &settings);
        ed.pointer_move(f64::from(t1x), f64::from(t1y), &settings);
        ed.pointer_up();
        if let AnnotationKind::Line { pts, .. } = &ed.project.floor(&fl_id).unwrap().annotations[0].kind {
            assert!(pts[1].dist(Vec2::new(3.5, 0.4)) < 1e-4);
        }

        // 3. Insert vertex on segment 0 and remove vertex 2 (both undoable)
        ed.insert_annot_line_vertex(&line_id, 0, Vec2::new(2.3, 0.85))
            .unwrap();
        if let AnnotationKind::Line { pts, .. } = &ed.project.floor(&fl_id).unwrap().annotations[0].kind {
            assert_eq!(pts.len(), 5);
        }
        ed.remove_annot_line_vertex(&line_id, 2).unwrap();
        if let AnnotationKind::Line { pts, .. } = &ed.project.floor(&fl_id).unwrap().annotations[0].kind {
            assert_eq!(pts.len(), 4);
        }

        // 4. SVG and PDF exports succeed for multi-vertex detail lines
        let opts = ExportOptions::default();
        let svg = render_svg(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(svg.contains("<polyline"));
        let pdf = render_pdf(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));

        // 5. Legacy two-point `{ start, end }` JSON deserializes seamlessly into `pts: [start, end]`!
        let legacy_line_json = r##"{
            "id": "an_legacy_line",
            "color": "#DC2626",
            "stroke_width": 2.2,
            "kind": {
                "type": "line",
                "start": { "x": 1.0, "y": 2.0 },
                "end": { "x": 5.0, "y": 6.0 },
                "start_arrow": "none",
                "end_arrow": "filled_arrow",
                "dashed": true
            }
        }"##;
        let parsed: Annotation = serde_json::from_str(legacy_line_json).unwrap();
        if let AnnotationKind::Line { pts, dashed, end_arrow, .. } = parsed.kind {
            assert_eq!(pts, vec![Vec2::new(1.0, 2.0), Vec2::new(5.0, 6.0)]);
            assert!(dashed);
            assert_eq!(end_arrow, ArrowEnd::FilledArrow);
        } else {
            panic!("Expected legacy Line to deserialize into AnnotationKind::Line");
        }
    }

    #[test]
    fn polygon_area_lock_projected_gradient_matches_derivation_worked_example() {
        use crate::geometry::{polygon_area, solve_polygon_area_lock, MIN_POLY_AREA};
        use crate::model::VertexLock;

        // Exact Section 6 worked example from `Polygon-Area-Lock-Derivation.md`:
        // A=(0,0), B=(8,0), C=(8,3), D=(5,3), E=(5,5), F=(0,5) -> area = 34 m².
        let orig = vec![
            Vec2::new(0.0, 0.0), // A: Free lock (Fixed)
            Vec2::new(8.0, 0.0), // B: X-axis lock
            Vec2::new(8.0, 3.0), // C: Dragged -> (9, 3)
            Vec2::new(5.0, 3.0), // D: Unlocked
            Vec2::new(5.0, 5.0), // E: Unlocked
            Vec2::new(0.0, 5.0), // F: Y-axis lock
        ];
        assert!((polygon_area(&orig) - 34.0).abs() < 1e-9);

        let mut proposed = orig.clone();
        proposed[2] = Vec2::new(9.0, 3.0);
        let fixed_mask = [false, false, true, false, false, false];
        let locks = [
            VertexLock::Fixed,
            VertexLock::AxisX,
            VertexLock::Unlocked,
            VertexLock::Unlocked,
            VertexLock::Unlocked,
            VertexLock::AxisY,
        ];

        let sol = solve_polygon_area_lock(&orig, &proposed, &fixed_mask, &locks, 34.0, MIN_POLY_AREA);
        assert!(sol.exact, "Solver should find exact solution: {:?}", sol.failure_reason);
        assert!((polygon_area(&sol.pts) - 34.0).abs() < 1e-9);

        // Verify EVERY vertex matches the worked table in Section 6 to 6 decimal places!
        assert!(sol.pts[0].dist(Vec2::new(0.0, 0.0)) < 1e-9); // A fixed
        assert!((sol.pts[1].x - 7.890994).abs() < 1e-5 && sol.pts[1].y.abs() < 1e-9); // B X-axis
        assert!(sol.pts[2].dist(Vec2::new(9.0, 3.0)) < 1e-9); // C dragged
        assert!(sol.pts[3].dist(Vec2::new(4.927329, 2.854658)) < 1e-5); // D unlocked
        assert!(sol.pts[4].dist(Vec2::new(4.927329, 4.818323)) < 1e-5); // E unlocked
        assert!(sol.pts[5].x.abs() < 1e-9 && (sol.pts[5].y - 4.818323).abs() < 1e-5); // F Y-axis

        // Custom axis lock along a 37° diagonal: vertex displacement must stay strictly parallel to 37°!
        let ang = 37.0_f64.to_radians();
        let u = Vec2::new(ang.cos(), ang.sin());
        let locks_custom = [
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Unlocked,
            VertexLock::AxisCustom { angle_rad: ang },
            VertexLock::Fixed,
            VertexLock::Fixed,
        ];
        let sol_c = solve_polygon_area_lock(&orig, &proposed, &fixed_mask, &locks_custom, 34.0, MIN_POLY_AREA);
        assert!(sol_c.exact);
        assert!((polygon_area(&sol_c.pts) - 34.0).abs() < 1e-9);
        let disp_d = Vec2::new(sol_c.pts[3].x - orig[3].x, sol_c.pts[3].y - orig[3].y);
        let perp_err = (disp_d.x * u.y - disp_d.y * u.x).abs();
        assert!(perp_err < 1e-9, "Custom axis vertex must slide strictly along angle, err={perp_err}");

        // All non-dragged vertices Fixed -> fails cleanly with informative message!
        let all_fixed = [VertexLock::Fixed; 6];
        let sol_fail = solve_polygon_area_lock(&orig, &proposed, &fixed_mask, &all_fixed, 34.0, MIN_POLY_AREA);
        assert!(!sol_fail.exact);
        assert!(sol_fail.failure_reason.as_deref().is_some_and(|m| m.contains("fixed")));
    }

    #[test]
    fn free_draw_and_triangle_smart_auto_locks_custom_axis_picker_and_area_lock() {
        use crate::model::VertexLock;

        let mut proj = Project::new_empty("SmartVertexLocksTest");
        // Room A: axis-aligned rect (0,0)-(4,4)
        let r_a = Footprint::new(
            "RefRect",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        // Room B: rotated 35° rect so we have a sloped wall to snap/pick against
        let r_b = Footprint::new(
            "SlopedRef",
            ShapeGeometry::Rect {
                x: 8.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 35.0_f64.to_radians(),
            },
        );
        let sloped_edge = r_b.geometry.wall_edge(0).unwrap();
        let sloped_mid = Vec2::new(
            (sloped_edge.0.x + sloped_edge.1.x) * 0.5,
            (sloped_edge.0.y + sloped_edge.1.y) * 0.5,
        );

        let id_a = r_a.id.clone();
        let id_b = r_b.id.clone();
        proj.floors[0].rooms.extend([
            Presence::new(&id_a, PresenceRole::Occupied),
            Presence::new(&id_b, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([r_a, r_b]);

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 120.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Free-Draw a 4-vertex room touching:
        //    v0 = (4, 0) -> RefRect's corner (auto Fixed!)
        //    v1 = (4, 2.5) -> RefRect's East vertical wall (auto AxisY!)
        //    v2 = (6, 4) -> open space (auto Unlocked!)
        //    v3 = sloped_mid -> SlopedRef's 35° North wall (auto AxisCustom!)
        ed.set_tool(Tool::FreeDraw);
        for pt in [
            Vec2::new(4.0, 0.0),
            Vec2::new(4.0, 2.5),
            Vec2::new(6.0, 4.0),
            sloped_mid,
            Vec2::new(4.0, 0.0), // close!
        ] {
            let (sx, sy) = ed.viewport().w2s(pt);
            ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
            ed.pointer_up();
        }
        let poly_fp = ed.anchor_footprint().unwrap().clone();
        let poly_id = poly_fp.id.clone();
        assert_eq!(poly_fp.vertex_lock(0), VertexLock::Fixed);
        assert_eq!(poly_fp.vertex_lock(1), VertexLock::AxisY);
        assert_eq!(poly_fp.vertex_lock(2), VertexLock::Unlocked);
        assert!(matches!(poly_fp.vertex_lock(3), VertexLock::AxisCustom { .. }));

        // 2. Lock area on the Free-Draw room, enter vertex-edit mode, drag v2 -> exact area preserved,
        //    v0 stays FIXED at (4,0), v1 slides ONLY along x=4 (AxisY), v3 slides ONLY along sloped edge!
        ed.toggle_area_lock(&poly_id, true);
        let orig_area = ed.project.footprint(&poly_id).unwrap().geometry.area();
        let orig_v3 = if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&poly_id).unwrap().geometry {
            pts[3]
        } else {
            panic!()
        };
        assert!(ed.enter_poly_vertex_edit(&poly_id));
        assert_eq!(ed.active_vertex_lock_badges().len(), 4);

        let h_v2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(2))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_v2.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(6.8, 5.2));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.pointer_up();

        let after_poly = ed.project.footprint(&poly_id).unwrap();
        assert!((after_poly.geometry.area() - orig_area).abs() < AREA_EPS);
        if let ShapeGeometry::Poly { pts } = &after_poly.geometry {
            assert!(pts[0].dist(Vec2::new(4.0, 0.0)) < 1e-6, "Fixed v0 must not move");
            assert!((pts[1].x - 4.0).abs() < 1e-6, "AxisY v1 must keep x=4");
            let e_dir = Vec2::new(
                sloped_edge.1.x - sloped_edge.0.x,
                sloped_edge.1.y - sloped_edge.0.y,
            );
            let elen = e_dir.x.hypot(e_dir.y);
            let dv3 = Vec2::new(pts[3].x - orig_v3.x, pts[3].y - orig_v3.y);
            let cross = ((dv3.x * e_dir.y - dv3.y * e_dir.x) / elen).abs();
            assert!(cross < 1e-6, "AxisCustom v3 must slide strictly along 35° wall, err={cross}");
        }

        // 3. Test interactive Custom Axis wall picker on v2 clicking SlopedRef's wall!
        ed.start_custom_axis_pick(&poly_id, 2);
        let (cx, cy) = ed.viewport().w2s(sloped_mid);
        let pick_toast = ed.handle_custom_axis_pick_click(f64::from(cx), f64::from(cy));
        assert!(pick_toast.is_some());
        assert!(ed.pending_custom_axis_lock.is_none());
        assert!(matches!(
            ed.project.footprint(&poly_id).unwrap().vertex_lock(2),
            VertexLock::AxisCustom { .. }
        ));

        // 4. Test Triangle auto-locks + set_area_target honoring vertex locks!
        let tri = Footprint::new(
            "SmartTri",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(0.0, 4.0), // RefRect bottom-left corner -> auto Fixed
                    Vec2::new(2.0, 4.0), // RefRect South horizontal wall -> auto AxisX
                    Vec2::new(1.0, 7.0), // open space -> auto Unlocked
                ],
            },
        );
        let tri_id = tri.id.clone();
        let pr_tri = Presence::new(&tri_id, PresenceRole::Occupied);
        let pr_tri_id = pr_tri.id.clone();
        ed.project.floors[0].rooms.push(pr_tri);
        ed.project.footprints.push(tri);
        ed.auto_infer_vertex_locks(&tri_id);
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Fixed);
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(1), VertexLock::AxisX);
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(2), VertexLock::Unlocked);

        ed.select_presence(&pr_tri_id, false);
        assert_eq!(ed.active_vertex_lock_badges().len(), 3);
        ed.set_area_target(&tri_id, 6.0).unwrap();
        let tri_after = ed.project.footprint(&tri_id).unwrap();
        assert!((tri_after.geometry.area() - 6.0).abs() < AREA_EPS);
        if let ShapeGeometry::Tri { v } = tri_after.geometry {
            assert!(v[0].dist(Vec2::new(0.0, 4.0)) < 1e-6, "Fixed Tri v0 must stay put");
            assert!((v[1].y - 4.0).abs() < 1e-6, "AxisX Tri v1 must stay on y=4");
        }
    }

    #[test]
    fn locked_l_room_with_four_glued_walls_resizes_via_remaining_two_free_walls() {
        use crate::geometry::walls_collinearity_error;
        use crate::model::WallRef;

        // Reproduce the exact screenshot:
        // Room 20 (area-locked L-room) glued on 4 walls:
        //   North (0) <-> Room 23 South (2)
        //   InnerV (1) <-> Room 12 West (edge 2)
        //   InnerH (2) <-> Room 12 South (edge 0)
        //   South (4) <-> Room 24 North (0)
        // Leaving ONLY East (3) and West (5) unglued!
        let mut proj = Project::new_empty("MultiGluedLockedLRoom");
        let r20 = Footprint::new(
            "Room 20",
            ShapeGeometry::L {
                x: 0.0,
                y: 2.0,
                w: 9.0,
                h: 3.5,
                leg_w: 4.0,
                leg_h: 1.5,
                rotation: 0.0,
            },
        );
        // North: y=2.0 (x=0..4), InnerV: x=4.0 (y=2..4), InnerH: y=4.0 (x=4..9),
        // East: x=9.0 (y=4..5.5), South: y=5.5 (x=0..9), West: x=0.0 (y=2..5.5).
        let r23 = Footprint::new(
            "Room 23",
            ShapeGeometry::Rect {
                x: 0.5,
                y: 0.0,
                w: 3.5,
                h: 2.0,
                rotation: 0.0,
            },
        );
        let r12 = Footprint::new(
            "Room 12",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(4.0, 4.0),
                    Vec2::new(7.5, 4.0),
                    Vec2::new(4.0, -3.0),
                ],
            },
        );
        let r24 = Footprint::new(
            "Room 24",
            ShapeGeometry::Rect {
                x: 2.0,
                y: 5.5,
                w: 4.0,
                h: 2.2,
                rotation: 0.0,
            },
        );

        let id20 = r20.id.clone();
        let id23 = r23.id.clone();
        let id12 = r12.id.clone();
        let id24 = r24.id.clone();
        let pr20 = Presence::new(&id20, PresenceRole::Occupied);
        let pr20_id = pr20.id.clone();
        proj.floors[0].rooms.extend([
            pr20,
            Presence::new(&id23, PresenceRole::Occupied),
            Presence::new(&id12, PresenceRole::Occupied),
            Presence::new(&id24, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([r20, r23, r12, r24]);

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 220.0;
        ed.viewport_mut().zoom = 40.0;

        // Glue all 4 walls!
        ed.glue_walls(
            WallRef { fp_id: id20.clone(), edge_index: 0 },
            WallRef { fp_id: id23.clone(), edge_index: 2 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id20.clone(), edge_index: 1 },
            WallRef { fp_id: id12.clone(), edge_index: 2 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id20.clone(), edge_index: 2 },
            WallRef { fp_id: id12.clone(), edge_index: 0 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id20.clone(), edge_index: 4 },
            WallRef { fp_id: id24.clone(), edge_index: 0 },
        )
        .unwrap();

        // Area-lock Room 20!
        ed.toggle_area_lock(&id20, true);
        let target_area = ed.project.footprint(&id20).unwrap().geometry.area();
        ed.select_presence(&pr20_id, false);

        // 1. Drag East wall (HandleId::E) right from x=9.0 -> x=11.0!
        //    MUST succeed with ZERO warning, keeping N/InnerV/InnerH/S glued & compensating via West!
        let h_e = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_e.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(11.0, h_e.pos.y));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "Dragging free East wall on 4-glued locked L-room must compensate via free West wall, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();

        let fp20 = ed.project.footprint(&id20).unwrap();
        assert!((fp20.geometry.area() - target_area).abs() < AREA_EPS);
        if let ShapeGeometry::L { x, w, y, h, leg_w, leg_h, .. } = fp20.geometry {
            assert!((x + w - 11.0).abs() < 1e-6, "East wall must move to 11.0");
            assert!(x > 0.5, "West wall must shift right to compensate locked area, got x={x}");
            assert!((x + leg_w - 4.0).abs() < 1e-6, "InnerV must stay glued at x=4.0");
            assert!((y - 2.0).abs() < 1e-6, "North must stay glued at y=2.0");
            assert!((y + h - leg_h - 4.0).abs() < 1e-6, "InnerH must stay glued at y=4.0");
            assert!((y + h - 5.5).abs() < 1e-6, "South must stay glued at y=5.5");
        }

        // 2. Drag West wall (HandleId::W) left to x=-1.0 -> East wall compensates smoothly!
        let h_w = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::W)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_w.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(-1.0, h_w.pos.y));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        assert!((ed.project.footprint(&id20).unwrap().geometry.area() - target_area).abs() < AREA_EPS);

        // Verify ALL 4 glues remained 100% collinear!
        for g in &ed.project.glues {
            let ea = ed.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
            let eb = ed.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
            let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
            assert!(cross < 1e-6 && dist < 1e-6);
        }
    }

    #[test]
    fn only_unlocked_vertex_glides_smoothly_along_iso_area_rail_on_freedraw_and_triangle() {
        use crate::model::VertexLock;

        let mut proj = Project::new_empty("IsoAreaGlideTest");

        // 1. Reproduce Room 39 screenshot: 5-vertex house-shaped Free-Draw room with 4 Fixed
        //    lower/side vertices and ONLY the top apex Unlocked!
        let mut house = Footprint::new(
            "Room 39",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(0.0, 4.0),   // v0: bottom-left (Fixed)
                    Vec2::new(3.0, 4.0),   // v1: bottom-right (Fixed)
                    Vec2::new(3.0, 1.5),   // v2: right eave (Fixed)
                    Vec2::new(1.5, -1.5),  // v3: top peak (Unlocked!)
                    Vec2::new(0.0, 1.5),   // v4: left eave (Fixed)
                ],
            },
        );
        house.vertex_locks = vec![
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Unlocked,
            VertexLock::Fixed,
        ];
        // Nearby reference Rect with vertical West wall at x = 6.0 to test snapping along the iso-area rail!
        let snap_ref = Footprint::new(
            "Ref Wall",
            ShapeGeometry::Rect {
                x: 6.0,
                y: -3.0,
                w: 2.0,
                h: 6.0,
                rotation: 0.0,
            },
        );
        // 2. Sloped-chord 5-vertex pentagon where chord v2(5,2)->v4(1,4) is tilted!
        let mut sloped_poly = Footprint::new(
            "Sloped Pent",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(10.0, 0.0),
                    Vec2::new(14.0, 0.0),
                    Vec2::new(15.0, 2.0), // v2 (Fixed)
                    Vec2::new(13.0, 5.0), // v3 (Unlocked!)
                    Vec2::new(11.0, 4.0), // v4 (Fixed)
                ],
            },
        );
        sloped_poly.vertex_locks = vec![
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Unlocked,
            VertexLock::Fixed,
        ];
        // 3. Triangle with 37°-sloped base (v0, v1 Fixed; v2 Unlocked!)
        let base_ang = 37.0_f64.to_radians();
        let mut tri = Footprint::new(
            "Sloped Tri",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(20.0, 0.0),
                    Vec2::new(20.0 + 4.0 * base_ang.cos(), 4.0 * base_ang.sin()),
                    Vec2::new(21.0, 4.0),
                ],
            },
        );
        tri.vertex_locks = vec![VertexLock::Fixed, VertexLock::Fixed, VertexLock::Unlocked];
        // 4. Concave U-room (5 vertices Fixed, inner vertex v3 Unlocked) to verify self-intersection guard!
        let mut concave = Footprint::new(
            "Concave Guard",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(30.0, 0.0), // v0 Fixed
                    Vec2::new(36.0, 0.0), // v1 Fixed
                    Vec2::new(36.0, 5.0), // v2 Fixed
                    Vec2::new(34.0, 2.0), // v3 Unlocked (moving far left crosses v4->v5!)
                    Vec2::new(32.0, 5.0), // v4 Fixed
                    Vec2::new(30.0, 5.0), // v5 Fixed
                ],
            },
        );
        concave.vertex_locks = vec![
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Unlocked,
            VertexLock::Fixed,
            VertexLock::Fixed,
        ];
        // 5. Zero-gradient other-vertex fallback: Quad where v0, v1 Fixed, v2 has AxisY while chord
        //    v1(44,0)->v3(44,4) is vertical so g_2 is horizontal (P_2 g_2 = 0); dragging v3 glides!
        let mut zero_grad = Footprint::new(
            "Zero Grad Fallback",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(40.0, 0.0), // v0 Fixed
                    Vec2::new(44.0, 0.0), // v1 Fixed
                    Vec2::new(46.0, 2.0), // v2 AxisY (zero projected gradient on vertical v1->v3!)
                    Vec2::new(44.0, 4.0), // v3 Unlocked
                ],
            },
        );
        zero_grad.vertex_locks = vec![
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::AxisY,
            VertexLock::Unlocked,
        ];

        let house_id = house.id.clone();
        let sloped_id = sloped_poly.id.clone();
        let tri_id = tri.id.clone();
        let concave_id = concave.id.clone();
        let zg_id = zero_grad.id.clone();

        let pr_house = Presence::new(&house_id, PresenceRole::Occupied);
        let pr_sloped = Presence::new(&sloped_id, PresenceRole::Occupied);
        let pr_tri = Presence::new(&tri_id, PresenceRole::Occupied);
        let pr_concave = Presence::new(&concave_id, PresenceRole::Occupied);
        let pr_zg = Presence::new(&zg_id, PresenceRole::Occupied);
        let pr_house_id = pr_house.id.clone();
        let pr_sloped_id = pr_sloped.id.clone();
        let pr_tri_id = pr_tri.id.clone();
        let pr_concave_id = pr_concave.id.clone();
        let pr_zg_id = pr_zg.id.clone();

        proj.floors[0].rooms.extend([
            pr_house,
            Presence::new(&snap_ref.id, PresenceRole::Occupied),
            pr_sloped,
            pr_tri,
            pr_concave,
            pr_zg,
        ]);
        proj.footprints
            .extend([house, snap_ref, sloped_poly, tri, concave, zero_grad]);

        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 220.0;
        ed.viewport_mut().zoom = 40.0;
        let no_snap_settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let snap_settings = AppSettings {
            snap: true,
            grid: false,
            ..AppSettings::default()
        };

        // --- Case 1: Room 39 peak glides smoothly along horizontal iso-area rail y = -1.5 ---
        ed.toggle_area_lock(&house_id, true);
        let house_area = ed.project.footprint(&house_id).unwrap().geometry.area();
        ed.select_presence(&pr_house_id, false);
        assert!(ed.enter_poly_vertex_edit(&house_id));
        let h_peak = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(3))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_peak.pos);
        // Drag mouse far right AND downward (8.0, 2.5) — way off the rail!
        let (tx, ty) = ed.viewport().w2s(Vec2::new(8.0, 2.5));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &no_snap_settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &no_snap_settings);
        assert!(
            !ed.poly_drag_rejected && ed.glue_drag_warning.is_none(),
            "Only-unlocked vertex must glide smoothly with ZERO rejection/warning, got rej={} warn={:?}",
            ed.poly_drag_rejected,
            ed.glue_drag_warning
        );
        ed.pointer_up();
        let house_after = ed.project.footprint(&house_id).unwrap();
        assert!((house_after.geometry.area() - house_area).abs() < AREA_EPS);
        if let ShapeGeometry::Poly { pts } = &house_after.geometry {
            assert!(
                pts[3].dist(Vec2::new(8.0, -1.5)) < 1e-6,
                "Peak must glide to (8.0, -1.5) parallel to eave chord, got {:?}",
                pts[3]
            );
            // All 4 Fixed vertices untouched
            assert!(pts[0].dist(Vec2::new(0.0, 4.0)) < 1e-9);
            assert!(pts[2].dist(Vec2::new(3.0, 1.5)) < 1e-9);
        }

        // Now drag peak back near Ref Wall's x = 6.0 with snapping ON (mouse offset vertically at y = 2.0)!
        let h_peak2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(3))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_peak2.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(6.05, 2.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &snap_settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &snap_settings);
        assert!(ed.glue_drag_warning.is_none() && !ed.poly_drag_rejected);
        ed.pointer_up();
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&house_id).unwrap().geometry {
            assert!(
                pts[3].dist(Vec2::new(6.0, -1.5)) < 1e-6,
                "Peak should snap cleanly to x=6.0 along iso-area rail, got {:?}",
                pts[3]
            );
        }

        // --- Case 2: Sloped-chord 5-vertex pentagon glides along tilted chord v2(15,2)->v4(11,4) ---
        ed.toggle_area_lock(&sloped_id, true);
        let sloped_area = ed.project.footprint(&sloped_id).unwrap().geometry.area();
        ed.select_presence(&pr_sloped_id, false);
        assert!(ed.enter_poly_vertex_edit(&sloped_id));
        let h_sv3 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(3))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_sv3.pos);
        // Chord dir e = (-4, 2) -> unit (-2/√5, 1/√5). Move along chord by -2*e_unit AND +3m perp!
        let e = Vec2::new(-4.0, 2.0);
        let elen = e.x.hypot(e.y);
        let eu = Vec2::new(e.x / elen, e.y / elen);
        let ep = Vec2::new(-eu.y, eu.x);
        let expected_v3 = Vec2::new(13.0 - 2.0 * eu.x, 5.0 - 2.0 * eu.y);
        let mouse_pt = Vec2::new(expected_v3.x + 3.0 * ep.x, expected_v3.y + 3.0 * ep.y);
        let (tx, ty) = ed.viewport().w2s(mouse_pt);
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &no_snap_settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &no_snap_settings);
        assert!(ed.glue_drag_warning.is_none() && !ed.poly_drag_rejected);
        ed.pointer_up();
        let sloped_after = ed.project.footprint(&sloped_id).unwrap();
        assert!((sloped_after.geometry.area() - sloped_area).abs() < AREA_EPS);
        if let ShapeGeometry::Poly { pts } = &sloped_after.geometry {
            assert!(
                pts[3].dist(expected_v3) < 1e-6,
                "Expected sloped iso-area glide to {expected_v3:?}, got {:?}",
                pts[3]
            );
        }

        // --- Case 3: Triangle with 2 Fixed vertices on 37°-sloped base glides smoothly ---
        ed.toggle_area_lock(&tri_id, true);
        let tri_area = ed.project.footprint(&tri_id).unwrap().geometry.area();
        ed.select_presence(&pr_tri_id, false);
        let h_tv2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(2))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_tv2.pos);
        let bu = Vec2::new(base_ang.cos(), base_ang.sin());
        let bp = Vec2::new(-bu.y, bu.x);
        let expected_tri_v2 = Vec2::new(21.0 + 3.5 * bu.x, 4.0 + 3.5 * bu.y);
        let tri_mouse = Vec2::new(
            expected_tri_v2.x + 2.5 * bp.x,
            expected_tri_v2.y + 2.5 * bp.y,
        );
        let (tx, ty) = ed.viewport().w2s(tri_mouse);
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &no_snap_settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &no_snap_settings);
        assert!(ed.glue_drag_warning.is_none());
        ed.pointer_up();
        let tri_after = ed.project.footprint(&tri_id).unwrap();
        assert!((tri_after.geometry.area() - tri_area).abs() < AREA_EPS);
        if let ShapeGeometry::Tri { v } = tri_after.geometry {
            assert!(
                v[2].dist(expected_tri_v2) < 1e-6,
                "Triangle apex must glide along 37° parallel rail to {expected_tri_v2:?}, got {:?}",
                v[2]
            );
        }

        // --- Case 4: Concave polygon rail drag crossing another wall rejects cleanly ---
        ed.toggle_area_lock(&concave_id, true);
        let concave_area = ed.project.footprint(&concave_id).unwrap().geometry.area();
        ed.select_presence(&pr_concave_id, false);
        assert!(ed.enter_poly_vertex_edit(&concave_id));
        let h_cv3 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(3))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_cv3.pos);
        // Drag slightly right (34.5, 2.0) -> valid glide along y = 2.0!
        let (ok_x, ok_y) = ed.viewport().w2s(Vec2::new(34.5, 2.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &no_snap_settings);
        ed.pointer_move(f64::from(ok_x), f64::from(ok_y), &no_snap_settings);
        assert!(ed.glue_drag_warning.is_none() && !ed.poly_drag_rejected);
        // Drag far left (25.0, 2.0) across the left vertical wall -> MUST reject self-intersection!
        let (bad_x, bad_y) = ed.viewport().w2s(Vec2::new(25.0, 2.0));
        ed.pointer_move(f64::from(bad_x), f64::from(bad_y), &no_snap_settings);
        assert!(ed.poly_drag_rejected);
        assert!(ed
            .glue_drag_warning
            .as_deref()
            .is_some_and(|w| w.contains("overlap")));
        ed.pointer_up();
        // Last valid position (34.5, 2.0) preserved with exact area!
        let c_after = ed.project.footprint(&concave_id).unwrap();
        assert!((c_after.geometry.area() - concave_area).abs() < AREA_EPS);
        if let ShapeGeometry::Poly { pts } = &c_after.geometry {
            assert!(pts[3].dist(Vec2::new(34.5, 2.0)) < 1e-6);
        }

        // --- Case 5: Zero-gradient other-vertex fallback still glides smoothly ---
        ed.toggle_area_lock(&zg_id, true);
        let zg_area = ed.project.footprint(&zg_id).unwrap().geometry.area();
        ed.select_presence(&pr_zg_id, false);
        assert!(ed.enter_poly_vertex_edit(&zg_id));
        let h_zv3 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(3))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_zv3.pos);
        // Chord v2(46,2)->v0(40,0) has direction (-6, -2). Drag v3 off-rail -> glides along chord!
        let (tx, ty) = ed.viewport().w2s(Vec2::new(41.0, 5.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &no_snap_settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &no_snap_settings);
        assert!(
            ed.glue_drag_warning.is_none() && !ed.poly_drag_rejected,
            "Zero-gradient other vertex should glide smoothly instead of deadlocking, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        let zg_after = ed.project.footprint(&zg_id).unwrap();
        assert!((zg_after.geometry.area() - zg_area).abs() < AREA_EPS);
        if let ShapeGeometry::Poly { pts } = &zg_after.geometry {
            assert!(pts[3].dist(Vec2::new(44.0, 4.0)) > 0.5, "v3 must have actually moved along rail");
        }
    }

    #[test]
    fn shift_respect_constraint_bind_live_mid_drag_snap_and_release() {
        use crate::model::{VertexLock, WallRef};

        let mut proj = Project::new_empty("ShiftConstraintBindTest");

        // 5-vertex Free-Draw room with every lock type represented:
        // v0: Fixed, v1: AxisX, v2: AxisY, v3: AxisCustom(35°), v4: Unlocked
        let ang35 = 35.0_f64.to_radians();
        let mut poly = Footprint::new(
            "Locked Poly",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(0.0, 0.0),  // v0 Fixed
                    Vec2::new(4.0, 0.0),  // v1 AxisX
                    Vec2::new(6.0, 3.0),  // v2 AxisY
                    Vec2::new(4.0, 6.0),  // v3 AxisCustom(35°)
                    Vec2::new(0.0, 5.0),  // v4 Unlocked
                ],
            },
        );
        poly.vertex_locks = vec![
            VertexLock::Fixed,
            VertexLock::AxisX,
            VertexLock::AxisY,
            VertexLock::AxisCustom { angle_rad: ang35 },
            VertexLock::Unlocked,
        ];

        // Triangle with AxisCustom(45°) apex and glued horizontal base
        let mut tri = Footprint::new(
            "Shift Tri",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(12.0, 4.0), // v0 Fixed (on glued base)
                    Vec2::new(16.0, 4.0), // v1 AxisX (on glued base)
                    Vec2::new(14.0, 0.0), // v2 AxisCustom(45°)
                ],
            },
        );
        tri.vertex_locks = vec![
            VertexLock::Fixed,
            VertexLock::AxisX,
            VertexLock::AxisCustom {
                angle_rad: std::f64::consts::FRAC_PI_4,
            },
        ];
        let base_rect = Footprint::new(
            "Tri Base",
            ShapeGeometry::Rect {
                x: 12.0,
                y: 4.0,
                w: 4.0,
                h: 2.0,
                rotation: 0.0,
            },
        );

        let poly_id = poly.id.clone();
        let tri_id = tri.id.clone();
        let base_id = base_rect.id.clone();
        let pr_poly = Presence::new(&poly_id, PresenceRole::Occupied);
        let pr_tri = Presence::new(&tri_id, PresenceRole::Occupied);
        let pr_poly_id = pr_poly.id.clone();
        let pr_tri_id = pr_tri.id.clone();
        proj.floors[0].rooms.extend([
            pr_poly,
            pr_tri,
            Presence::new(&base_id, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([poly, tri, base_rect]);

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 100.0;
        ed.viewport_mut().pan_y = 100.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Area Lock OFF — Drag AxisX vertex v1 freely from (4,0) to (7.5, -2.5),
        //    then press Shift mid-drag WITHOUT moving mouse -> snaps instantly to (7.5, 0.0)!
        //    Release Shift mid-drag WITHOUT moving mouse -> returns instantly to (7.5, -2.5)!
        ed.select_presence(&pr_poly_id, false);
        assert!(ed.enter_poly_vertex_edit(&poly_id));
        let h_v1 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(1))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_v1.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(7.5, -2.5));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&poly_id).unwrap().geometry {
            assert!(pts[1].dist(Vec2::new(7.5, -2.5)) < 1e-6);
        }
        // Press Shift mid-drag!
        ed.shift_held = true;
        ed.refresh_active_gesture(&settings);
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&poly_id).unwrap().geometry {
            assert!(
                pts[1].dist(Vec2::new(7.5, 0.0)) < 1e-6,
                "Pressing Shift mid-drag must snap AxisX vertex onto y=0 through original (4,0), got {:?}",
                pts[1]
            );
        }
        // Release Shift mid-drag!
        ed.shift_held = false;
        ed.refresh_active_gesture(&settings);
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&poly_id).unwrap().geometry {
            assert!(pts[1].dist(Vec2::new(7.5, -2.5)) < 1e-6);
        }
        // Press Shift again and finish drag!
        ed.shift_held = true;
        ed.refresh_active_gesture(&settings);
        ed.pointer_up();
        ed.shift_held = false;
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&poly_id).unwrap().geometry {
            assert!(pts[1].dist(Vec2::new(7.5, 0.0)) < 1e-6);
        }
        ed.undo();

        // 2. Drag AxisCustom(35°) vertex v3 freely from (4,6), press Shift -> projects strictly onto
        //    35° line passing through original (4,6)!
        let h_v3 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(3))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_v3.pos);
        let target_raw = Vec2::new(6.0, 9.0);
        let (tx, ty) = ed.viewport().w2s(target_raw);
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.shift_held = true;
        ed.refresh_active_gesture(&settings);
        ed.pointer_up();
        ed.shift_held = false;
        let u35 = Vec2::new(ang35.cos(), ang35.sin());
        let expected_t = (target_raw.x - 4.0) * u35.x + (target_raw.y - 6.0) * u35.y;
        let expected_v3 = Vec2::new(4.0 + expected_t * u35.x, 6.0 + expected_t * u35.y);
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&poly_id).unwrap().geometry {
            assert!(
                pts[3].dist(expected_v3) < 1e-6,
                "AxisCustom(35°) Shift snap must land at {expected_v3:?}, got {:?}",
                pts[3]
            );
        }
        ed.undo();

        // 3. Drag Fixed vertex v0 freely to (-2, -2) (allowed without Shift!), press Shift mid-drag ->
        //    instantly pins back to original (0, 0)!
        let h_v0 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(0))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_v0.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(-2.0, -2.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&poly_id).unwrap().geometry {
            assert!(pts[0].dist(Vec2::new(-2.0, -2.0)) < 1e-6);
        }
        ed.shift_held = true;
        ed.refresh_active_gesture(&settings);
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&poly_id).unwrap().geometry {
            assert!(
                pts[0].dist(Vec2::new(0.0, 0.0)) < 1e-6,
                "Shift on Fixed vertex must snap back to original (0,0), got {:?}",
                pts[0]
            );
        }
        ed.cancel_gesture();
        ed.shift_held = false;

        // 4. Combined Shift + Area Lock ON: drag AxisX vertex v1 off-axis, press Shift ->
        //    v1 snaps onto y=0 AND unlocked v4 re-solves to maintain EXACT locked area!
        ed.toggle_area_lock(&poly_id, true);
        let locked_area = ed.project.footprint(&poly_id).unwrap().geometry.area();
        let h_v1_b = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(1))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_v1_b.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(5.5, -1.5));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!((ed.project.footprint(&poly_id).unwrap().geometry.area() - locked_area).abs() < AREA_EPS);
        ed.shift_held = true;
        ed.refresh_active_gesture(&settings);
        assert!(ed.glue_drag_warning.is_none());
        let after_shift = ed.project.footprint(&poly_id).unwrap();
        assert!((after_shift.geometry.area() - locked_area).abs() < AREA_EPS);
        if let ShapeGeometry::Poly { pts } = &after_shift.geometry {
            assert!(
                pts[1].dist(Vec2::new(5.5, 0.0)) < 1e-6,
                "Combined Shift + Area Lock must keep v1 on y=0 at (5.5,0), got {:?}",
                pts[1]
            );
            assert!(pts[0].dist(Vec2::new(0.0, 0.0)) < 1e-6, "Fixed v0 must stay fixed");
        }
        ed.pointer_up();
        ed.shift_held = false;

        // 5. Triangle Shift bind (both unglued AxisCustom apex AND glued Fixed base vertex!)
        ed.glue_walls(
            WallRef {
                fp_id: tri_id.clone(),
                edge_index: 0,
            },
            WallRef {
                fp_id: base_id.clone(),
                edge_index: 0,
            },
        )
        .unwrap();
        ed.select_presence(&pr_tri_id, false);
        // 5a: Drag unglued apex v2 (AxisCustom 45° at (14, 0)) to (16, 0) then press Shift ->
        //     projects onto 45° line through (14, 0) -> (15, 1)!
        let h_tv2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(2))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_tv2.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(16.0, 0.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.shift_held = true;
        ed.refresh_active_gesture(&settings);
        ed.pointer_up();
        ed.shift_held = false;
        if let ShapeGeometry::Tri { v } = ed.project.footprint(&tri_id).unwrap().geometry {
            assert!(
                v[2].dist(Vec2::new(15.0, 1.0)) < 1e-6,
                "Triangle apex Shift bind on 45° axis expected (15,1), got {:?}",
                v[2]
            );
        }
        // 5b: Drag glued base vertex v0 (Fixed at (12, 4)) along glued y=4 rail to (10, 4),
        //     press Shift -> pins straight back to (12, 4)!
        let h_tv0 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(0))
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_tv0.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(10.0, 4.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        if let ShapeGeometry::Tri { v } = ed.project.footprint(&tri_id).unwrap().geometry {
            assert!(v[0].dist(Vec2::new(10.0, 4.0)) < 1e-6);
        }
        ed.shift_held = true;
        ed.refresh_active_gesture(&settings);
        if let ShapeGeometry::Tri { v } = ed.project.footprint(&tri_id).unwrap().geometry {
            assert!(
                v[0].dist(Vec2::new(12.0, 4.0)) < 1e-6,
                "Shift on glued Fixed vertex must pin back to (12,4), got {:?}",
                v[0]
            );
        }
        ed.cancel_gesture();
        ed.shift_held = false;
    }

    #[test]
    fn glued_l_room_and_rect_set_area_target_free_walls_first_and_kill_switch_fallback() {
        use crate::geometry::walls_collinearity_error;
        use crate::model::WallRef;

        // Reproduce Room 41 screenshot:
        // Room 41 (L-room, 22.37 m² area-locked) glued on 4 walls:
        //   North (0) <-> Room 44 South (2)
        //   InnerV (1) <-> Room 42 West (edge 2)
        //   InnerH (2) <-> Room 42 South (edge 0)
        //   South (4) <-> Room 43 North (0)
        // Leaving ONLY East (3) and West (5) free!
        let mut proj = Project::new_empty("GluedSetAreaTargetTest");
        let r41 = Footprint::new(
            "Room 41",
            ShapeGeometry::L {
                x: 0.0,
                y: 2.0,
                w: 10.0,
                h: 3.7,
                leg_w: 2.0,
                leg_h: 1.85,
                rotation: 0.0,
            },
        );
        // Area = 2.0 * 3.7 + 8.0 * 1.85 = 7.4 + 14.8 = 22.20 m².
        let r44 = Footprint::new(
            "Room 44",
            ShapeGeometry::Rect {
                x: -1.0,
                y: 0.0,
                w: 3.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        let r42 = Footprint::new(
            "Room 42",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(2.0, 3.85),
                    Vec2::new(6.2, 3.85),
                    Vec2::new(2.0, 0.35),
                ],
            },
        );
        let r43 = Footprint::new(
            "Room 43",
            ShapeGeometry::Rect {
                x: -0.5,
                y: 5.7,
                w: 4.5,
                h: 1.85,
                rotation: 0.0,
            },
        );

        let id41 = r41.id.clone();
        let id44 = r44.id.clone();
        let id42 = r42.id.clone();
        let id43 = r43.id.clone();
        proj.floors[0].rooms.extend([
            Presence::new(&id41, PresenceRole::Occupied),
            Presence::new(&id44, PresenceRole::Occupied),
            Presence::new(&id42, PresenceRole::Occupied),
            Presence::new(&id43, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([r41, r44, r42, r43]);

        let mut ed = EditorState::open(proj);
        ed.glue_walls(
            WallRef { fp_id: id41.clone(), edge_index: 0 },
            WallRef { fp_id: id44.clone(), edge_index: 2 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id41.clone(), edge_index: 1 },
            WallRef { fp_id: id42.clone(), edge_index: 2 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id41.clone(), edge_index: 2 },
            WallRef { fp_id: id42.clone(), edge_index: 0 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id41.clone(), edge_index: 4 },
            WallRef { fp_id: id43.clone(), edge_index: 0 },
        )
        .unwrap();
        ed.toggle_area_lock(&id41, true);

        let orig44 = ed.project.footprint(&id44).unwrap().geometry.clone();
        let orig42 = ed.project.footprint(&id42).unwrap().geometry.clone();
        let orig43 = ed.project.footprint(&id43).unwrap().geometry.clone();

        let assert_all_glues_collinear = |editor: &EditorState| {
            for g in &editor.project.glues {
                let ea = editor.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
                let eb = editor.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
                let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
                assert!(cross < 1e-6 && dist < 1e-6, "Glue broke: cross={cross} dist={dist}");
            }
        };

        // 1. Grow Room 41 from 22.20 m² -> 28.00 m²: ONLY free walls (East & West) move!
        //    All 3 glued neighbor rooms stay 100% UNCHANGED!
        ed.set_area_target(&id41, 28.0).unwrap();
        let g41_big = ed.project.footprint(&id41).unwrap().geometry.clone();
        assert!((g41_big.area() - 28.0).abs() < AREA_EPS);
        assert_eq!(ed.project.footprint(&id44).unwrap().geometry, orig44);
        assert_eq!(ed.project.footprint(&id42).unwrap().geometry, orig42);
        assert_eq!(ed.project.footprint(&id43).unwrap().geometry, orig43);
        if let ShapeGeometry::L { x, y, w, h, leg_w, leg_h, .. } = g41_big {
            assert!(x < 0.0, "Free West wall should expand left");
            assert!(x + w > 10.0, "Free East wall should expand right");
            assert!((y - 2.0).abs() < 1e-6, "Glued North wall must stay at y=2.0");
            assert!((x + leg_w - 2.0).abs() < 1e-6, "Glued InnerV must stay at x=2.0");
            assert!((y + h - leg_h - 3.85).abs() < 1e-6, "Glued InnerH must stay at y=3.85");
            assert!((y + h - 5.7).abs() < 1e-6, "Glued South wall must stay at y=5.7");
        }
        assert_all_glues_collinear(&ed);

        // 2. Shrink Room 41 from 28.00 m² -> 10.00 m² (West hits MIN_DIM first, East absorbs rest!):
        //    STILL zero glued walls moved orthogonally!
        ed.set_area_target(&id41, 10.0).unwrap();
        let g41_small = ed.project.footprint(&id41).unwrap().geometry.clone();
        assert!((g41_small.area() - 10.0).abs() < AREA_EPS);
        assert_eq!(ed.project.footprint(&id44).unwrap().geometry, orig44);
        assert_eq!(ed.project.footprint(&id42).unwrap().geometry, orig42);
        assert_eq!(ed.project.footprint(&id43).unwrap().geometry, orig43);
        assert_all_glues_collinear(&ed);

        // 3. Shrink BELOW free-wall minimum (min with N/InnerV/InnerH/S fixed is 0.5*3.7 + 0.5*1.85 = 2.775 m²):
        //    Target = 2.20 m²!
        //    3a. Kill switch OFF (`false`) -> MUST error cleanly without mutating anything!
        assert!(ed.set_area_target_with_fallback(&id41, 2.20, false).is_err());
        assert_eq!(ed.project.footprint(&id41).unwrap().geometry, g41_small);
        assert_eq!(ed.project.footprint(&id43).unwrap().geometry, orig43);
        //    3b. Kill switch ON (`true`) -> Pass 2 last resort adjusts 1 glued wall + partner cleanly!
        let fallback_toast = ed.set_area_target_with_fallback(&id41, 2.20, true).unwrap();
        assert!(fallback_toast.is_some());
        assert!((ed.project.footprint(&id41).unwrap().geometry.area() - 2.20).abs() < AREA_EPS);
        assert_all_glues_collinear(&ed);
        // Single Undo restores BOTH Room 41 and the shifted neighbor atomically!
        ed.undo();
        assert_eq!(ed.project.footprint(&id41).unwrap().geometry, g41_small);
        assert_eq!(ed.project.footprint(&id44).unwrap().geometry, orig44);
        assert_eq!(ed.project.footprint(&id43).unwrap().geometry, orig43);

        // 4. Rotated 35° glued L-room + notch Rect: `set_area_target` adjusts free walls at 35° cleanly!
        let rot = 35.0_f64.to_radians();
        let l_rot = Footprint::new(
            "RotL",
            ShapeGeometry::L {
                x: 20.0,
                y: 0.0,
                w: 6.0,
                h: 5.0,
                leg_w: 2.0,
                leg_h: 2.0,
                rotation: rot,
            },
        );
        // Place notch rect rigidly matching the L-room's rotated inner notch [22..26] x [0..3]
        let l_piv = l_rot.geometry.rotation_pivot();
        let r_notch_unrot = ShapeGeometry::Rect {
            x: 22.0,
            y: 0.0,
            w: 4.0,
            h: 3.0,
            rotation: 0.0,
        };
        let r_rot = Footprint::new("RotNotch", r_notch_unrot.rotate_around(l_piv, rot));
        let l_rot_id = l_rot.id.clone();
        let r_rot_id = r_rot.id.clone();
        ed.project.floors[0].rooms.extend([
            Presence::new(&l_rot_id, PresenceRole::Occupied),
            Presence::new(&r_rot_id, PresenceRole::Occupied),
        ]);
        ed.project.footprints.extend([l_rot, r_rot]);
        ed.glue_walls(
            WallRef { fp_id: l_rot_id.clone(), edge_index: 1 },
            WallRef { fp_id: r_rot_id.clone(), edge_index: 3 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: l_rot_id.clone(), edge_index: 2 },
            WallRef { fp_id: r_rot_id.clone(), edge_index: 2 },
        )
        .unwrap();
        let orig_r_rot = ed.project.footprint(&r_rot_id).unwrap().geometry.clone();
        ed.set_area_target(&l_rot_id, 26.0).unwrap();
        assert!((ed.project.footprint(&l_rot_id).unwrap().geometry.area() - 26.0).abs() < AREA_EPS);
        assert_eq!(
            ed.project.footprint(&r_rot_id).unwrap().geometry,
            orig_r_rot,
            "Rotated glued notch partner must remain untouched during Pass 1"
        );
        assert_all_glues_collinear(&ed);

        // 5. 4-wall-glued Rect (ZERO free walls!) surrounded by 3 locked rooms + 1 unlocked room:
        //    - Kill switch OFF -> Err!
        //    - Kill switch ON -> Pass 2 smartly picks the ONE unlocked neighbor wall!
        //    - Lock that 4th neighbor (and pin its ortho wall too) -> even Pass 2 returns Err cleanly!
        let mut p2 = Project::new_empty("AllGluedRectFallback");
        let center = Footprint::new(
            "Core",
            ShapeGeometry::Rect { x: 4.0, y: 4.0, w: 4.0, h: 4.0, rotation: 0.0 },
        );
        let top = Footprint::new(
            "Top",
            ShapeGeometry::Rect { x: 4.0, y: 1.0, w: 4.0, h: 3.0, rotation: 0.0 },
        );
        let bot = Footprint::new(
            "Bot",
            ShapeGeometry::Rect { x: 4.0, y: 8.0, w: 4.0, h: 3.0, rotation: 0.0 },
        );
        let left = Footprint::new(
            "Left",
            ShapeGeometry::Rect { x: 1.0, y: 4.0, w: 3.0, h: 4.0, rotation: 0.0 },
        );
        let right = Footprint::new(
            "Right",
            ShapeGeometry::Rect { x: 8.0, y: 4.0, w: 4.0, h: 4.0, rotation: 0.0 },
        );
        let cid = center.id.clone();
        let tid = top.id.clone();
        let bid = bot.id.clone();
        let lid = left.id.clone();
        let rid = right.id.clone();
        for id in [&cid, &tid, &bid, &lid, &rid] {
            p2.floors[0].rooms.push(Presence::new(id, PresenceRole::Occupied));
        }
        p2.footprints.extend([center, top, bot, left, right]);
        let mut ed2 = EditorState::open(p2);
        ed2.glue_walls(WallRef { fp_id: cid.clone(), edge_index: 0 }, WallRef { fp_id: tid.clone(), edge_index: 2 }).unwrap();
        ed2.glue_walls(WallRef { fp_id: cid.clone(), edge_index: 2 }, WallRef { fp_id: bid.clone(), edge_index: 0 }).unwrap();
        ed2.glue_walls(WallRef { fp_id: cid.clone(), edge_index: 3 }, WallRef { fp_id: lid.clone(), edge_index: 1 }).unwrap();
        ed2.glue_walls(WallRef { fp_id: cid.clone(), edge_index: 1 }, WallRef { fp_id: rid.clone(), edge_index: 3 }).unwrap();
        // Lock Top, Bot, Left (leaving ONLY Right unlocked!)
        ed2.toggle_area_lock(&tid, true);
        ed2.toggle_area_lock(&bid, true);
        ed2.toggle_area_lock(&lid, true);

        let orig_top = ed2.project.footprint(&tid).unwrap().geometry.clone();
        let orig_bot = ed2.project.footprint(&bid).unwrap().geometry.clone();
        let orig_left = ed2.project.footprint(&lid).unwrap().geometry.clone();

        // Kill switch OFF -> must reject!
        assert!(ed2.set_area_target_with_fallback(&cid, 20.0, false).is_err());
        // Kill switch ON -> prefers unlocked Right neighbor, shifts East wall right by +1.0 m!
        ed2.set_area_target_with_fallback(&cid, 20.0, true).unwrap();
        assert!((ed2.project.footprint(&cid).unwrap().geometry.area() - 20.0).abs() < AREA_EPS);
        assert_eq!(ed2.project.footprint(&tid).unwrap().geometry, orig_top);
        assert_eq!(ed2.project.footprint(&bid).unwrap().geometry, orig_bot);
        assert_eq!(ed2.project.footprint(&lid).unwrap().geometry, orig_left);
        if let ShapeGeometry::Rect { x, w, .. } = ed2.project.footprint(&rid).unwrap().geometry {
            assert!((x - 9.0).abs() < 1e-6 && (w - 3.0).abs() < 1e-6);
        }
        assert_all_glues_collinear(&ed2);

        // If Right is pushed past its minimum width (e.g. target 31.5 m² -> Right would be 0.125m < 0.5m)
        // AND Top/Bot/Left are also glued orthogonally so none can yield -> Err cleanly!
        let cap_top = Footprint::new(
            "CapTop",
            ShapeGeometry::Rect { x: 8.0, y: 1.0, w: 4.0, h: 3.0, rotation: 0.0 },
        );
        let cap_id = cap_top.id.clone();
        ed2.project.floors[0].rooms.push(Presence::new(&cap_id, PresenceRole::Occupied));
        ed2.project.footprints.push(cap_top);
        ed2.glue_walls(WallRef { fp_id: rid.clone(), edge_index: 0 }, WallRef { fp_id: cap_id.clone(), edge_index: 2 }).unwrap();
        ed2.glue_walls(WallRef { fp_id: tid.clone(), edge_index: 1 }, WallRef { fp_id: cap_id.clone(), edge_index: 3 }).unwrap();
        ed2.toggle_area_lock(&rid, true);
        // Now try shrinking Core to an impossible 1.0 m² (below MIN_DIM on all single-wall moves):
        assert!(ed2.set_area_target_with_fallback(&cid, 1.0, true).is_err());
        assert_all_glues_collinear(&ed2);
    }

    #[test]
    fn crazy_geometry_e2e_edge_case_stress_suite() {
        use crate::export::{render_pdf, render_png, render_svg, ExportOptions};
        use crate::geometry::{
            polygon_area, polygon_is_simple, solve_polygon_area_lock, walls_collinearity_error,
            MIN_POLY_AREA,
        };
        use crate::model::{LeaderAnchorMode, LeaderAttachment, VertexLock, WallRef};

        // =====================================================================
        // A. 8-vertex concave U-room in BOTH CCW and CW winding with mixed locks:
        //    insert vertex, remove vertex, undo/redo, lock sync, & set_area_target!
        // =====================================================================
        let u_ccw = vec![
            Vec2::new(0.0, 0.0),
            Vec2::new(6.0, 0.0),
            Vec2::new(6.0, 5.0),
            Vec2::new(4.5, 5.0),
            Vec2::new(4.5, 2.0),
            Vec2::new(1.5, 2.0),
            Vec2::new(1.5, 5.0),
            Vec2::new(0.0, 5.0),
        ];
        let mut u_cw = u_ccw.clone();
        u_cw.reverse();
        let u_locks = [
            VertexLock::Fixed,
            VertexLock::AxisX,
            VertexLock::Unlocked,
            VertexLock::AxisCustom {
                angle_rad: 60.0_f64.to_radians(),
            },
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::AxisY,
            VertexLock::Unlocked,
        ];
        for (winding_name, pts) in [("CCW", &u_ccw), ("CW", &u_cw)] {
            let mut locks_ordered = u_locks.to_vec();
            if winding_name == "CW" {
                locks_ordered.reverse();
            }
            let base_area = polygon_area(pts);
            let fm = vec![false; pts.len()];
            // Grow & shrink via projected-gradient solver on concave 8-gon!
            for target in [base_area + 4.5, base_area - 3.0] {
                let sol = solve_polygon_area_lock(pts, pts, &fm, &locks_ordered, target, MIN_POLY_AREA);
                assert!(
                    sol.exact,
                    "8-vertex concave {winding_name} target={target} failed: {:?}",
                    sol.failure_reason
                );
                assert!((polygon_area(&sol.pts) - target).abs() < AREA_EPS);
                assert!(polygon_is_simple(&sol.pts));
            }
        }

        // =====================================================================
        // B. Section 7 `b == 0` zero-gradient adjacent-pair quadratic solver!
        //    Axis-aligned 4×4 square where v0, v1 are Fixed, v2 has AxisY (chord v1->v3 is horizontal?
        //    Wait: for v2=(4,4), prev=v1=(4,0), next=v3=(0,4) -> chord=(-4,4), g_2=(2,2)!
        //    So lock v2 to AxisCustom(135°) [u=(-1/√2, 1/√2) ⊥ g_2] AND v3=(0,4) [prev=(4,4), next=(0,0) ->
        //    chord=(-4,-4), g_3=(-2,2)] locked to AxisCustom(45°) [u=(1/√2, 1/√2) ⊥ g_3]!
        //    Then P_2 g_2 == 0 AND P_3 g_3 == 0 -> `b == 0` identically, yet u_2 × u_3 != 0!
        // =====================================================================
        let sq = vec![
            Vec2::new(0.0, 0.0),
            Vec2::new(4.0, 0.0),
            Vec2::new(4.0, 4.0),
            Vec2::new(0.0, 4.0),
        ];
        let sq_locks = [
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::AxisCustom {
                angle_rad: 135.0_f64.to_radians(),
            },
            VertexLock::AxisCustom {
                angle_rad: 45.0_f64.to_radians(),
            },
        ];
        let sol_b0 = solve_polygon_area_lock(&sq, &sq, &[false; 4], &sq_locks, 18.0, MIN_POLY_AREA);
        assert!(
            sol_b0.exact,
            "Section 7 b==0 adjacent-pair solver must succeed: {:?}",
            sol_b0.failure_reason
        );
        assert!((polygon_area(&sol_b0.pts) - 18.0).abs() < AREA_EPS);
        assert!(polygon_is_simple(&sol_b0.pts));

        // =====================================================================
        // C. Glued 3-room chain (Rect <-> locked L-room <-> locked Poly) +
        //    coupled GlueWallDrag, coupled 45°-snap Rotate, Ctrl+C/Ctrl+V cluster,
        //    AND attached text leader following solver-compensated polygon vertex!
        // =====================================================================
        let mut proj = Project::new_empty("CrazyChainE2E");
        let fl_id = proj.floors[0].id.clone();
        let rect_a = Footprint::new(
            "Wing A",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let l_b = Footprint::new(
            "Core L",
            ShapeGeometry::L {
                x: 4.0,
                y: 0.0,
                w: 6.0,
                h: 4.0,
                leg_w: 2.5,
                leg_h: 2.0,
                rotation: 0.0,
            },
        );
        // Poly C glued along its West edge (10,2)->(10,4) to Core L's East edge (edge 3)
        let mut poly_c = Footprint::new(
            "Annex Poly",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(10.0, 2.0), // v0
                    Vec2::new(14.0, 2.0), // v1 Unlocked
                    Vec2::new(14.0, 4.0), // v2 Unlocked
                    Vec2::new(10.0, 4.0), // v3
                ],
            },
        );
        poly_c.vertex_locks = vec![
            VertexLock::Fixed,
            VertexLock::Unlocked,
            VertexLock::Unlocked,
            VertexLock::Fixed,
        ];
        // Extreme aspect-ratio rotated room (20m × 0.55m at 17°) for numerical stability & export test
        let thin_rot = Footprint::new(
            "Thin Gallery",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 12.0,
                w: 20.0,
                h: 0.55,
                rotation: 17.0_f64.to_radians(),
            },
        );
        // Area-locked Triangle glued to a Rect to verify `move_wall_to_plane` honors Tri vertex_locks!
        let tri_host = Footprint::new(
            "Tri Host",
            ShapeGeometry::Rect {
                x: 20.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let mut tri_glued = Footprint::new(
            "Locked Glued Tri",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(20.0, 3.0), // v0 Fixed
                    Vec2::new(24.0, 3.0), // v1 Fixed
                    Vec2::new(22.0, 7.0), // v2 AxisY (must slide vertically when base moves!)
                ],
            },
        );
        tri_glued.vertex_locks = vec![VertexLock::Fixed, VertexLock::Fixed, VertexLock::AxisY];

        let id_a = rect_a.id.clone();
        let id_b = l_b.id.clone();
        let id_c = poly_c.id.clone();
        let id_thin = thin_rot.id.clone();
        let id_thost = tri_host.id.clone();
        let id_tg = tri_glued.id.clone();

        let pr_a = Presence::new(&id_a, PresenceRole::Occupied);
        let pr_b = Presence::new(&id_b, PresenceRole::Occupied);
        let pr_c = Presence::new(&id_c, PresenceRole::Occupied);
        let pr_thost = Presence::new(&id_thost, PresenceRole::Occupied);
        let pr_a_id = pr_a.id.clone();
        let pr_b_id = pr_b.id.clone();
        let pr_c_id = pr_c.id.clone();
        let pr_thost_id = pr_thost.id.clone();

        proj.floors[0].rooms.extend([
            pr_a,
            pr_b,
            pr_c,
            Presence::new(&id_thin, PresenceRole::Occupied),
            pr_thost,
            Presence::new(&id_tg, PresenceRole::Occupied),
        ]);
        proj.footprints
            .extend([rect_a, l_b, poly_c, thin_rot, tri_host, tri_glued]);

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 120.0;
        ed.viewport_mut().zoom = 40.0;

        // Glue Wing A.East (1) <-> Core L.West (5), and Core L.East (3) <-> Annex Poly edge 3 (v3->v0)
        ed.glue_walls(
            WallRef { fp_id: id_a.clone(), edge_index: 1 },
            WallRef { fp_id: id_b.clone(), edge_index: 5 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id_b.clone(), edge_index: 3 },
            WallRef { fp_id: id_c.clone(), edge_index: 3 },
        )
        .unwrap();
        // Glue Tri Host.South (2) <-> Locked Glued Tri edge 0 (v0->v1)
        ed.glue_walls(
            WallRef { fp_id: id_thost.clone(), edge_index: 2 },
            WallRef { fp_id: id_tg.clone(), edge_index: 0 },
        )
        .unwrap();

        ed.toggle_area_lock(&id_b, true);
        ed.toggle_area_lock(&id_c, true);
        ed.toggle_area_lock(&id_tg, true);
        let b_area = ed.project.footprint(&id_b).unwrap().geometry.area();
        let c_area = ed.project.footprint(&id_c).unwrap().geometry.area();
        let tg_area = ed.project.footprint(&id_tg).unwrap().geometry.area();

        // Attach a text annotation leader to Annex Poly vertex v1 (which moves when locked Poly solves!)
        let txt_id = ed
            .add_text_annotation(Vec2::new(15.5, 1.0), "Annex Corner")
            .unwrap();
        if let Some(an) = ed
            .project
            .floor_mut(&fl_id)
            .unwrap()
            .annotations
            .iter_mut()
            .find(|a| a.id == txt_id)
            && let AnnotationKind::Text {
                has_leader,
                leader_tip,
                leader_attach,
                ..
            } = &mut an.kind
        {
            *has_leader = true;
            *leader_tip = Some(Vec2::new(14.0, 2.0));
            *leader_attach = Some(LeaderAttachment {
                fp_id: id_c.clone(),
                mode: LeaderAnchorMode::Vertex { index: 1 },
            });
        }

        // C1. Drag shared wall between Tri Host and Locked Glued Tri down by +0.8 m ->
        //     Locked Glued Tri's apex v2 MUST honor its AxisY lock (x stays 22.0!) and preserve exact area!
        ed.select_presence(&pr_thost_id, false);
        let h_ths = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::S)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_ths.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_ths.pos.x, 3.8));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "Pushing glued wall on AxisY-locked Tri must succeed, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        let tg_after = ed.project.footprint(&id_tg).unwrap();
        assert!((tg_after.geometry.area() - tg_area).abs() < AREA_EPS);
        if let ShapeGeometry::Tri { v } = tg_after.geometry {
            assert!((v[0].y - 3.8).abs() < 1e-6 && (v[1].y - 3.8).abs() < 1e-6);
            assert!(
                (v[2].x - 22.0).abs() < 1e-6 && v[2].y > 7.5,
                "Tri apex v2 must stay on AxisY (x=22.0) and shift down, got {:?}",
                v[2]
            );
        }

        // C2. Drag Wing A <-> Core L shared seam right by +0.8 m!
        //     Core L stays area-locked via its free walls (N/S/Inner), Annex Poly stays glued at x=10!
        ed.clear_selection();
        let (seam_x, seam_y) = ed.viewport().w2s(Vec2::new(4.0, 2.0));
        let (dest_x, dest_y) = ed.viewport().w2s(Vec2::new(4.8, 2.0));
        ed.pointer_down(f64::from(seam_x), f64::from(seam_y), false, false, &settings);
        ed.pointer_move(f64::from(dest_x), f64::from(dest_y), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "Coupled drag on glued chain Wing A <-> locked Core L must succeed, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        assert!((ed.project.footprint(&id_b).unwrap().geometry.area() - b_area).abs() < AREA_EPS);
        assert!((ed.project.footprint(&id_c).unwrap().geometry.area() - c_area).abs() < AREA_EPS);

        // C3. Drag Core L's glued East wall (pushed into locked Annex Poly!) ->
        //     Annex Poly's unlocked v1, v2 compensate to keep exact `c_area` AND attached text leader follows v1!
        ed.select_presence(&pr_b_id, false);
        let h_be = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_be.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(10.8, h_be.pos.y));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "Pushing glued wall into locked Poly with unlocked v1/v2 must solve cleanly, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        let c_after = ed.project.footprint(&id_c).unwrap();
        assert!((c_after.geometry.area() - c_area).abs() < AREA_EPS);
        if let ShapeGeometry::Poly { pts } = &c_after.geometry {
            let leader_pos = ed
                .project
                .floor(&fl_id)
                .unwrap()
                .annotations
                .iter()
                .find(|a| a.id == txt_id)
                .unwrap()
                .resolved_leader_tip(&ed.project, &fl_id)
                .unwrap();
            assert!(
                leader_pos.dist(pts[1]) < 1e-6,
                "Attached text leader must track solver-compensated poly vertex v1!"
            );
        }

        // Now lock v1 & v2 on Annex Poly as Fixed too, and push Core L's East wall -> MUST block cleanly!
        ed.set_vertex_lock(&id_c, 1, VertexLock::Fixed);
        ed.set_vertex_lock(&id_c, 2, VertexLock::Fixed);
        let c_before_block = ed.project.footprint(&id_c).unwrap().geometry.clone();
        let h_be2 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::E)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_be2.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(11.6, h_be2.pos.y));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.glue_drag_warning.is_some());
        ed.pointer_up();
        assert_eq!(ed.project.footprint(&id_c).unwrap().geometry, c_before_block);

        // C4. Rotate entire 3-room glued chain via Wing A's rotation handle -> all 3 rooms rotate
        //     rigidly together and EVERY glue stays 100% collinear!
        ed.select_presence(&pr_a_id, false);
        let h_rot = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Rotate)
            .unwrap();
        let piv = ed.project.footprint(&id_a).unwrap().geometry.rotation_pivot();
        let (sx, sy) = ed.viewport().w2s(h_rot.pos);
        // Rotate by ~45° clockwise (triggers 45° magnetic snap!)
        let target_rot = Vec2::new(piv.x + 2.0, piv.y - 2.0);
        let (tx, ty) = ed.viewport().w2s(target_rot);
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.pointer_up();
        assert!((ed.project.footprint(&id_b).unwrap().geometry.area() - b_area).abs() < AREA_EPS);
        assert!((ed.project.footprint(&id_c).unwrap().geometry.area() - c_area).abs() < AREA_EPS);
        for g in &ed.project.glues {
            let ea = ed.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
            let eb = ed.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
            let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
            assert!(cross < 1e-5 && dist < 1e-5, "Glue broke after cluster rotation: cross={cross} dist={dist}");
        }

        // C5. Copy + Paste the entire 3-room rotated glued cluster -> preserves internal glues & locks!
        ed.selection = vec![pr_a_id, pr_b_id, pr_c_id];
        let glues_before = ed.project.glues.len();
        assert!(ed.copy_selection().is_some());
        ed.begin_paste(&settings);
        assert!(ed.paste_preview.is_some());
        ed.update_paste_preview(Vec2::new(0.0, 20.0), &settings);
        assert!(ed.commit_paste().is_some());
        assert_eq!(
            ed.project.glues.len(),
            glues_before + 2,
            "Pasted 3-room glued chain must preserve its 2 internal glues!"
        );

        // C6. Vertex insert/remove on a glued polygon keeps BOTH `vertex_locks` AND glue edge indices
        //     in exact sync, and Undo restores everything cleanly!
        let mut gpoly = Footprint::new(
            "Glued Index Poly",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(30.0, 0.0), // v0 Fixed
                    Vec2::new(34.0, 0.0), // v1 AxisX
                    Vec2::new(36.0, 2.0), // v2 Unlocked
                    Vec2::new(34.0, 4.0), // v3 Fixed
                    Vec2::new(30.0, 4.0), // v4 AxisY
                ],
            },
        );
        gpoly.vertex_locks = vec![
            VertexLock::Fixed,
            VertexLock::AxisX,
            VertexLock::Unlocked,
            VertexLock::Fixed,
            VertexLock::AxisY,
        ];
        let gpoly_partner = Footprint::new(
            "Glued Partner",
            ShapeGeometry::Rect {
                x: 30.0,
                y: 4.0,
                w: 4.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        let gpoly_id = gpoly.id.clone();
        let gpart_id = gpoly_partner.id.clone();
        ed.project.floors[0].rooms.extend([
            Presence::new(&gpoly_id, PresenceRole::Occupied),
            Presence::new(&gpart_id, PresenceRole::Occupied),
        ]);
        ed.project.footprints.extend([gpoly, gpoly_partner]);
        // Glue edge 3 ((34,4)->(30,4)) to Partner North (edge 0)
        ed.glue_walls(
            WallRef { fp_id: gpoly_id.clone(), edge_index: 3 },
            WallRef { fp_id: gpart_id.clone(), edge_index: 0 },
        )
        .unwrap();
        // Insert vertex on edge 1 ((34,0)->(36,2)) -> glue on edge 3 must shift to edge 4!
        ed.insert_poly_vertex(&gpoly_id, 1, Vec2::new(35.0, 1.0))
            .unwrap();
        let fp_after_ins = ed.project.footprint(&gpoly_id).unwrap();
        assert_eq!(fp_after_ins.vertex_locks.len(), 6);
        assert_eq!(fp_after_ins.vertex_lock(4), VertexLock::Fixed);
        assert_eq!(fp_after_ins.vertex_lock(5), VertexLock::AxisY);
        assert!(
            ed.project.glues.iter().any(|g| {
                (g.a.fp_id == gpoly_id && g.a.edge_index == 4)
                    || (g.b.fp_id == gpoly_id && g.b.edge_index == 4)
            }),
            "Glue index must shift from 3 -> 4 after inserting vertex on edge 1"
        );
        // Remove vertex 1 -> glue on edge 4 must shift back to edge 3!
        ed.remove_poly_vertex(&gpoly_id, 1).unwrap();
        assert!(
            ed.project.glues.iter().any(|g| {
                (g.a.fp_id == gpoly_id && g.a.edge_index == 3)
                    || (g.b.fp_id == gpoly_id && g.b.edge_index == 3)
            }),
            "Glue index must shift from 4 -> 3 after removing vertex 1"
        );
        // Undo twice -> back to exact original 5 vertices, locks, and glue index 3!
        ed.undo();
        ed.undo();
        let fp_restored = ed.project.footprint(&gpoly_id).unwrap();
        assert_eq!(fp_restored.vertex_count(), 5);
        assert_eq!(fp_restored.vertex_lock(3), VertexLock::Fixed);
        assert!(ed.project.glues.iter().any(|g| {
            (g.a.fp_id == gpoly_id && g.a.edge_index == 3)
                || (g.b.fp_id == gpoly_id && g.b.edge_index == 3)
        }));

        // C7. Multi-floor Option B shared footprint: add Floor 2 with OpenToBelow of Core L,
        //     resize Core L via `set_area_target` -> Floor 2 stays synced & validates cleanly!
        ed.add_floor();
        let fl2_id = ed.active_floor_id.clone();
        ed.switch_floor(&fl_id);
        ed.show_on_other_floors(&id_b, &[(fl2_id.clone(), PresenceRole::OpenToBelow)]);
        let b_new_target = b_area + 2.5;
        ed.set_area_target(&id_b, b_new_target).unwrap();
        assert!((ed.project.footprint(&id_b).unwrap().geometry.area() - b_new_target).abs() < AREA_EPS);
        assert!(ed.project.floor(&fl2_id).unwrap().rooms.iter().any(|r| r.fp_id == id_b));

        // C8. Negative-discriminant fallback in `solve_polygon_area_lock` (Section 7):
        //     Two adjacent unlocked vertices moving together along `d` would yield a > 0 with
        //     b² + 4ae < 0 for a large negative deficit; single-vertex fallback still hits exact area!
        let tall_quad = vec![
            Vec2::new(0.0, 0.0),
            Vec2::new(10.0, 0.0),
            Vec2::new(10.0, 1.0),
            Vec2::new(0.0, 1.0),
        ];
        // Area = 10.0. Keep v0, v1 Fixed; v2, v3 Unlocked; ask for target = 2.0 (large drop!)
        let sol_neg = solve_polygon_area_lock(
            &tall_quad,
            &tall_quad,
            &[false; 4],
            &[
                VertexLock::Fixed,
                VertexLock::Fixed,
                VertexLock::Unlocked,
                VertexLock::Unlocked,
            ],
            2.0,
            MIN_POLY_AREA,
        );
        assert!(
            sol_neg.exact,
            "Large area drop on thin quad must still solve cleanly: {:?}",
            sol_neg.failure_reason
        );
        assert!((polygon_area(&sol_neg.pts) - 2.0).abs() < AREA_EPS);
        assert!(polygon_is_simple(&sol_neg.pts));

        // C9. Thin 20m × 0.55m 17°-rotated room + entire crazy scene: label anchor inside room,
        //     project validates cleanly, and SVG / PNG / PDF exports all succeed with zero NaNs!
        let thin_fp = ed.project.footprint(&id_thin).unwrap();
        assert!(thin_fp.geometry.hit_test(thin_fp.label_anchor(), 1e-3));
        assert!(ed.project.validate().is_ok());
        let opts = ExportOptions::default();
        let svg = render_svg(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(!svg.contains("NaN"));
        let png = render_png(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let pdf = render_pdf(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
    }

    #[test]
    fn single_vertex_area_fallback_spec_regression_cases_both_windings() {
        use crate::geometry::{
            polygon_area, polygon_is_simple, signed_polygon_area, solve_polygon_area_lock,
            MIN_POLY_AREA,
        };
        use crate::model::VertexLock;

        // Exact L-shaped room from `Single-Vertex-Area-Fallback.md` (target area = 34 m²):
        // A=(0,0), B=(8,0), C=(8,3), D=(5,3), E=(5,5), F=(0,5).
        let orig = vec![
            Vec2::new(0.0, 0.0), // 0: A
            Vec2::new(8.0, 0.0), // 1: B
            Vec2::new(8.0, 3.0), // 2: C
            Vec2::new(5.0, 3.0), // 3: D
            Vec2::new(5.0, 5.0), // 4: E
            Vec2::new(0.0, 5.0), // 5: F
        ];
        assert!((signed_polygon_area(&orig) - 34.0).abs() < 1e-9);

        // --- Regression Case 1: Negative discriminant (-1.4375) ---
        // Move A -> (0, 1). C = AxisY, D = AxisX, B/E/F = Fixed.
        // Proposed area = 30, e = 4. Fallback tries C first (w_C = 2.25 > w_D = 1.0) -> C = (8, 17/3)!
        let mut p1 = orig.clone();
        p1[0] = Vec2::new(0.0, 1.0);
        let fm1 = [true, false, false, false, false, false];
        let locks1 = [
            VertexLock::Unlocked, // A (dragged)
            VertexLock::Fixed,    // B
            VertexLock::AxisY,    // C
            VertexLock::AxisX,    // D
            VertexLock::Fixed,    // E
            VertexLock::Fixed,    // F
        ];
        let sol1 = solve_polygon_area_lock(&orig, &p1, &fm1, &locks1, 34.0, MIN_POLY_AREA);
        assert!(sol1.exact, "Case 1 must succeed via single-vertex fallback: {:?}", sol1.failure_reason);
        assert!((signed_polygon_area(&sol1.pts) - 34.0).abs() < 1e-9);
        assert!(polygon_is_simple(&sol1.pts));
        assert!(sol1.pts[0].dist(Vec2::new(0.0, 1.0)) < 1e-9, "Dragged A must stay (0,1)");
        assert!(
            sol1.pts[2].dist(Vec2::new(8.0, 17.0 / 3.0)) < 1e-9,
            "C must move to (8, 17/3), got {:?}",
            sol1.pts[2]
        );
        assert!(sol1.pts[3].dist(Vec2::new(5.0, 3.0)) < 1e-9, "D must remain unchanged at (5,3)");

        // Reversed vertex order (signed area = -34 m²) -> exact same physical coordinates!
        let orig_rev: Vec<Vec2> = orig.iter().copied().rev().collect();
        let p1_rev: Vec<Vec2> = p1.iter().copied().rev().collect();
        let fm1_rev: Vec<bool> = fm1.iter().copied().rev().collect();
        let locks1_rev: Vec<VertexLock> = locks1.iter().copied().rev().collect();
        assert!((signed_polygon_area(&orig_rev) + 34.0).abs() < 1e-9);
        let sol1_rev =
            solve_polygon_area_lock(&orig_rev, &p1_rev, &fm1_rev, &locks1_rev, 34.0, MIN_POLY_AREA);
        assert!(sol1_rev.exact);
        assert!((signed_polygon_area(&sol1_rev.pts) + 34.0).abs() < 1e-9);
        let sol1_rev_unrev: Vec<Vec2> = sol1_rev.pts.iter().copied().rev().collect();
        for (a, b) in sol1.pts.iter().zip(sol1_rev_unrev.iter()) {
            assert!(a.dist(*b) < 1e-9, "Reversed winding mismatch: {a:?} vs {b:?}");
        }

        // --- Regression Case 2: First single-vertex correction ALSO fails (AB/CD cross) ---
        // Move F -> (-3, 5). C = AxisY, E = AxisX, A/B/D = Fixed.
        // Proposed area = 41.5, e = -7.5. Simultaneous & C alone cross; E alone (-2.5, 5) succeeds
        // with C cleanly restored to (8, 3)!
        let mut p2 = orig.clone();
        p2[5] = Vec2::new(-3.0, 5.0);
        let fm2 = [false, false, false, false, false, true];
        let locks2 = [
            VertexLock::Fixed,    // A
            VertexLock::Fixed,    // B
            VertexLock::AxisY,    // C
            VertexLock::Fixed,    // D
            VertexLock::AxisX,    // E
            VertexLock::Unlocked, // F (dragged)
        ];
        let sol2 = solve_polygon_area_lock(&orig, &p2, &fm2, &locks2, 34.0, MIN_POLY_AREA);
        assert!(sol2.exact, "Case 2 must succeed on second candidate E: {:?}", sol2.failure_reason);
        assert!((signed_polygon_area(&sol2.pts) - 34.0).abs() < 1e-9);
        assert!(polygon_is_simple(&sol2.pts));
        assert!(sol2.pts[5].dist(Vec2::new(-3.0, 5.0)) < 1e-9, "Dragged F must stay (-3,5)");
        assert!(
            sol2.pts[2].dist(Vec2::new(8.0, 3.0)) < 1e-9,
            "Rejected C movement must be discarded (back to (8,3)), got {:?}",
            sol2.pts[2]
        );
        assert!(
            sol2.pts[4].dist(Vec2::new(-2.5, 5.0)) < 1e-9,
            "E alone must move to (-2.5, 5), got {:?}",
            sol2.pts[4]
        );

        // Reversed vertex order on Case 2 -> exact same physical coordinates!
        let p2_rev: Vec<Vec2> = p2.iter().copied().rev().collect();
        let fm2_rev: Vec<bool> = fm2.iter().copied().rev().collect();
        let locks2_rev: Vec<VertexLock> = locks2.iter().copied().rev().collect();
        let sol2_rev =
            solve_polygon_area_lock(&orig_rev, &p2_rev, &fm2_rev, &locks2_rev, 34.0, MIN_POLY_AREA);
        assert!(sol2_rev.exact);
        assert!((signed_polygon_area(&sol2_rev.pts) + 34.0).abs() < 1e-9);
        let sol2_rev_unrev: Vec<Vec2> = sol2_rev.pts.iter().copied().rev().collect();
        for (a, b) in sol2.pts.iter().zip(sol2_rev_unrev.iter()) {
            assert!(a.dist(*b) < 1e-9, "Case 2 reversed winding mismatch: {a:?} vs {b:?}");
        }

        // Verify area recomputed cleanly
        assert!((polygon_area(&sol1.pts) - 34.0).abs() < 1e-9);
        assert!((polygon_area(&sol2.pts) - 34.0).abs() < 1e-9);
    }

    #[test]
    fn manual_vs_automatic_vertex_locks_survive_move_nudge_rotate_and_paste() {
        use crate::model::VertexLock;

        let mut proj = Project::new_empty("ManualVsAutoLocksTest");
        let ref_rect = Footprint::new(
            "Anchor Rect",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        // Free-Draw quad touching Ref Rect:
        // v0=(4,0) on corner (auto Fixed), v1=(4,2.5) on East wall (auto AxisY),
        // v2=(7,2.5) open (auto Unlocked), v3=(7,0) open (auto Unlocked).
        let poly = Footprint::new(
            "Test Poly",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(4.0, 0.0),
                    Vec2::new(4.0, 2.5),
                    Vec2::new(7.0, 2.5),
                    Vec2::new(7.0, 0.0),
                ],
            },
        );
        let tri = Footprint::new(
            "Test Tri",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(0.0, 4.0), // corner -> auto Fixed
                    Vec2::new(2.0, 4.0), // South wall -> auto AxisX
                    Vec2::new(1.0, 7.0), // open -> auto Unlocked
                ],
            },
        );
        let poly_id = poly.id.clone();
        let tri_id = tri.id.clone();
        let pr_poly = Presence::new(&poly_id, PresenceRole::Occupied);
        let pr_tri = Presence::new(&tri_id, PresenceRole::Occupied);
        let pr_poly_id = pr_poly.id.clone();
        let pr_tri_id = pr_tri.id.clone();
        proj.floors[0].rooms.extend([
            Presence::new(&ref_rect.id, PresenceRole::Occupied),
            pr_poly,
            pr_tri,
        ]);
        proj.footprints.extend([ref_rect, poly, tri]);

        let mut ed = EditorState::open(proj);
        ed.auto_infer_vertex_locks(&poly_id);
        ed.auto_infer_vertex_locks(&tri_id);
        assert_eq!(ed.project.footprint(&poly_id).unwrap().vertex_lock(0), VertexLock::Fixed);
        assert_eq!(ed.project.footprint(&poly_id).unwrap().vertex_lock(1), VertexLock::AxisY);
        assert!(!ed.project.footprint(&poly_id).unwrap().is_vertex_lock_manual(0));
        assert!(!ed.project.footprint(&poly_id).unwrap().is_vertex_lock_manual(1));

        // User MANUALLY sets:
        // - Poly v0 -> AxisX (manual!)
        // - Poly v2 -> Custom 30° (manual!)
        // - Poly v3 -> Fixed (manual!)
        // Leaving ONLY Poly v1 automatic (`AxisY`, manual = false)!
        let custom30 = VertexLock::AxisCustom {
            angle_rad: 30.0_f64.to_radians(),
        };
        ed.set_vertex_lock(&poly_id, 0, VertexLock::AxisX);
        ed.set_vertex_lock(&poly_id, 2, custom30);
        ed.set_vertex_lock(&poly_id, 3, VertexLock::Fixed);
        // On Tri: manually set v0 -> Unlocked (manual!) and v2 -> AxisY (manual!); leave v1 auto!
        ed.set_vertex_lock(&tri_id, 0, VertexLock::Unlocked);
        ed.set_vertex_lock(&tri_id, 2, VertexLock::AxisY);

        // 1. Move Poly far away into open space via nudge AND mouse drag!
        ed.select_presence(&pr_poly_id, false);
        ed.nudge_selection(10.0, 5.0);
        let fp_p = ed.project.footprint(&poly_id).unwrap();
        // Manual locks MUST NOT be overwritten!
        assert_eq!(fp_p.vertex_lock(0), VertexLock::AxisX);
        assert_eq!(fp_p.vertex_lock(2), custom30);
        assert_eq!(fp_p.vertex_lock(3), VertexLock::Fixed);
        assert!(fp_p.is_vertex_lock_manual(0));
        assert!(fp_p.is_vertex_lock_manual(2));
        assert!(fp_p.is_vertex_lock_manual(3));
        // Automatic v1 moved off the East wall into open space -> MUST update to Unlocked!
        assert_eq!(fp_p.vertex_lock(1), VertexLock::Unlocked);
        assert!(!fp_p.is_vertex_lock_manual(1));

        // 2. Move Tri away via nudge -> manual v0 (Unlocked) & v2 (AxisY) preserved; auto v1 updated!
        ed.select_presence(&pr_tri_id, false);
        ed.nudge_selection(0.0, 6.0);
        let fp_t = ed.project.footprint(&tri_id).unwrap();
        assert_eq!(fp_t.vertex_lock(0), VertexLock::Unlocked);
        assert_eq!(fp_t.vertex_lock(1), VertexLock::Unlocked); // auto updated!
        assert_eq!(fp_t.vertex_lock(2), VertexLock::AxisY);
        assert!(fp_t.is_vertex_lock_manual(0));
        assert!(!fp_t.is_vertex_lock_manual(1));
        assert!(fp_t.is_vertex_lock_manual(2));

        // Move Tri BACK onto Ref Rect's corner (0,4) -> manual v0 stays Unlocked (NOT overwritten to Fixed!),
        // while auto v1 updates back to AxisX!
        ed.nudge_selection(0.0, -6.0);
        let fp_t2 = ed.project.footprint(&tri_id).unwrap();
        assert_eq!(
            fp_t2.vertex_lock(0),
            VertexLock::Unlocked,
            "Manual Unlocked on Tri v0 must NOT be overwritten when moved back onto a corner!"
        );
        assert_eq!(
            fp_t2.vertex_lock(1),
            VertexLock::AxisX,
            "Auto Tri v1 must re-infer AxisX when moved back onto South wall!"
        );

        // 3. Insert & remove vertex on Poly preserves `vertex_locks_manual` index alignment!
        ed.insert_poly_vertex(&poly_id, 1, Vec2::new(15.5, 7.5))
            .unwrap();
        let fp_ins = ed.project.footprint(&poly_id).unwrap();
        assert_eq!(fp_ins.vertex_locks.len(), 5);
        assert_eq!(fp_ins.vertex_locks_manual, vec![true, false, false, true, true]);
        assert_eq!(fp_ins.vertex_lock(3), custom30);
        assert_eq!(fp_ins.vertex_lock(4), VertexLock::Fixed);
        ed.remove_poly_vertex(&poly_id, 2).unwrap();
        let fp_rem = ed.project.footprint(&poly_id).unwrap();
        assert_eq!(fp_rem.vertex_locks_manual, vec![true, false, true, true]);

        // 4. Copy + Paste preserves manual flags cleanly!
        ed.select_presence(&pr_poly_id, false);
        let settings = AppSettings::default();
        ed.copy_selection();
        ed.begin_paste(&settings);
        ed.update_paste_preview(Vec2::new(20.0, 20.0), &settings);
        ed.commit_paste();
        let pasted = ed.anchor_footprint().unwrap();
        assert_eq!(pasted.vertex_lock(0), VertexLock::AxisX);
        assert_eq!(pasted.vertex_lock(2), custom30);
        assert_eq!(pasted.vertex_lock(3), VertexLock::Fixed);
        assert!(pasted.is_vertex_lock_manual(0) && pasted.is_vertex_lock_manual(2));
    }

    #[test]
    fn three_click_rotate_tool_pivot_ray_live_angle_45_snap_glued_cluster_and_esc() {
        use crate::editor::RotateToolStage;
        use crate::geometry::walls_collinearity_error;
        use crate::model::WallRef;

        let mut proj = Project::new_empty("ThreeClickRotateToolTest");
        let r1 = Footprint::new(
            "Room A",
            ShapeGeometry::Rect {
                x: 2.0,
                y: 2.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let r2 = Footprint::new(
            "Room B",
            ShapeGeometry::Rect {
                x: 6.0,
                y: 2.0,
                w: 3.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let id1 = r1.id.clone();
        let id2 = r2.id.clone();
        let pr1 = Presence::new(&id1, PresenceRole::Occupied);
        let pr1_id = pr1.id.clone();
        proj.floors[0].rooms.extend([
            pr1,
            Presence::new(&id2, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([r1, r2]);

        let settings = AppSettings {
            snap: true,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 120.0;
        ed.viewport_mut().zoom = 40.0;

        // Glue Room A East (1) <-> Room B West (3)
        ed.glue_walls(
            WallRef { fp_id: id1.clone(), edge_index: 1 },
            WallRef { fp_id: id2.clone(), edge_index: 3 },
        )
        .unwrap();

        // 1. Pre-select Room A, switch to Tool::Rotate -> MUST keep Room A selected!
        ed.select_presence(&pr1_id, false);
        ed.set_tool(Tool::Rotate);
        assert_eq!(ed.selection, vec![pr1_id.clone()]);

        // Click 1 near SW corner (2.02, 5.98) -> snaps to exact vertex (2.0, 6.0)!
        let (p1x, p1y) = ed.viewport().w2s(Vec2::new(2.02, 5.98));
        ed.pointer_down(f64::from(p1x), f64::from(p1y), false, false, &settings);
        ed.pointer_up();
        match ed.rotate_draft.as_ref().map(|d| &d.stage) {
            Some(RotateToolStage::PickingRefRay { pivot, .. }) => {
                assert!(pivot.dist(Vec2::new(2.0, 6.0)) < 1e-6);
            }
            other => panic!("Expected PickingRefRay, got {other:?}"),
        }

        // Click 2 near SE corner (5.98, 6.02) -> snaps to exact vertex (6.0, 6.0), ref_angle = 0°!
        let (p2x, p2y) = ed.viewport().w2s(Vec2::new(5.98, 6.02));
        ed.pointer_move(f64::from(p2x), f64::from(p2y), &settings);
        ed.pointer_down(f64::from(p2x), f64::from(p2y), false, false, &settings);
        ed.pointer_up();
        assert!(matches!(
            ed.rotate_draft.as_ref().map(|d| &d.stage),
            Some(RotateToolStage::Rotating { .. })
        ));

        // Move mouse to +43° from horizontal ray (within 8° magnetic snap window -> snaps to +45°!)
        let a43 = 43.0_f64.to_radians();
        let target_43 = Vec2::new(2.0 + 4.0 * a43.cos(), 6.0 + 4.0 * a43.sin());
        let (m1x, m1y) = ed.viewport().w2s(target_43);
        ed.pointer_move(f64::from(m1x), f64::from(m1y), &settings);
        if let Some(RotateToolStage::Rotating {
            delta_angle_rad,
            snapped_45,
            ..
        }) = ed.rotate_draft.as_ref().map(|d| &d.stage)
        {
            assert!(*snapped_45, "43° should magnetically snap to 45°");
            assert!((delta_angle_rad.to_degrees() - 45.0).abs() < 1e-6);
        } else {
            panic!("Expected Rotating stage");
        }

        // Hold Alt mid-rotation -> immediately bypasses 45° snap back to exact 43°!
        ed.alt_held = true;
        ed.refresh_active_gesture(&settings);
        if let Some(RotateToolStage::Rotating {
            delta_angle_rad,
            snapped_45,
            ..
        }) = ed.rotate_draft.as_ref().map(|d| &d.stage)
        {
            assert!(!*snapped_45);
            assert!((delta_angle_rad.to_degrees() - 43.0).abs() < 0.05);
        }
        ed.alt_held = false;
        ed.refresh_active_gesture(&settings);

        // Click 3 confirms 45° rotation of BOTH glued rooms around exact pivot (2.0, 6.0)!
        let toast = ed.pointer_down(f64::from(m1x), f64::from(m1y), false, false, &settings);
        ed.pointer_up();
        assert!(toast.is_some());
        assert!(ed.rotate_draft.is_none());
        assert_eq!(ed.tool, Tool::Select);
        assert!((ed.project.footprint(&id1).unwrap().geometry.rotation().to_degrees() - 45.0).abs() < 1e-6);
        assert!((ed.project.footprint(&id2).unwrap().geometry.rotation().to_degrees() - 45.0).abs() < 1e-6);
        // Verify SW corner stayed pinned at exact pivot (2.0, 6.0)!
        let poly1 = ed.project.footprint(&id1).unwrap().geometry.outline_polygon().unwrap();
        assert!(
            poly1.iter().any(|v| v.dist(Vec2::new(2.0, 6.0)) < 1e-6),
            "Pivot corner (2,6) must remain fixed under 3-click rotation"
        );
        // Verify glue stayed 100% collinear!
        let ea = ed.project.footprint(&id1).unwrap().geometry.wall_edge(1).unwrap();
        let eb = ed.project.footprint(&id2).unwrap().geometry.wall_edge(3).unwrap();
        let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
        assert!(cross < 1e-6 && dist < 1e-6);

        // 2. Start another 3-click rotation with NO room selected (auto-picks room at Click 1!),
        //    spin to 90°, then press Esc -> cleanly cancels and restores!
        let before_esc = ed.project.clone();
        ed.clear_selection();
        ed.set_tool(Tool::Rotate);
        let (px, py) = ed.viewport().w2s(Vec2::new(2.0, 6.0));
        ed.pointer_down(f64::from(px), f64::from(py), false, false, &settings);
        ed.pointer_up();
        assert!(!ed.selection.is_empty(), "Click 1 with empty selection must auto-select room");
        let (rx, ry) = ed.viewport().w2s(Vec2::new(6.0, 6.0));
        ed.pointer_down(f64::from(rx), f64::from(ry), false, false, &settings);
        ed.pointer_up();
        let (tx, ty) = ed.viewport().w2s(Vec2::new(2.0, 10.0));
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.cancel_rotate_tool());
        assert_eq!(ed.project, before_esc);
    }

    #[test]
    fn osnap_options_and_perpendicular_parallel_edge_highlighting() {
        use crate::model::{SnapOptionKind, SnapOptions};
        use crate::snap::SnapKind;

        let mut proj = Project::new_empty("OsnapOptionsTest");
        // 35°-rotated guide rectangle in clear open space
        let rot35 = 35.0_f64.to_radians();
        let guide = Footprint::new(
            "Guide 35",
            ShapeGeometry::Rect {
                x: 2.0,
                y: 2.0,
                w: 5.0,
                h: 2.0,
                rotation: rot35,
            },
        );
        // Movable room sitting south of the 35° guide
        let mover = Footprint::new(
            "Mover",
            ShapeGeometry::Rect {
                x: 10.0,
                y: 8.0,
                w: 2.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        // Editable Free-Draw room to test Perpendicular & Parallel vertex dragging
        let poly = Footprint::new(
            "Edit Poly",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(0.0, 10.0),
                    Vec2::new(4.0, 10.0),
                    Vec2::new(4.0, 13.0),
                    Vec2::new(0.0, 13.0),
                ],
            },
        );
        // Off-screen 22°-rotated room (MUST NOT trigger Parallel/Perpendicular!)
        let off_guide = Footprint::new(
            "Offscreen 22",
            ShapeGeometry::Rect {
                x: 50.0,
                y: 50.0,
                w: 6.0,
                h: 2.0,
                rotation: 22.0_f64.to_radians(),
            },
        );

        let guide_id = guide.id.clone();
        let mover_id = mover.id.clone();
        let poly_id = poly.id.clone();
        let pr_mover = Presence::new(&mover_id, PresenceRole::Occupied);
        let pr_poly = Presence::new(&poly_id, PresenceRole::Occupied);
        let pr_mover_id = pr_mover.id.clone();
        let pr_poly_id = pr_poly.id.clone();
        proj.floors[0].rooms.extend([
            Presence::new(&guide_id, PresenceRole::Occupied),
            pr_mover,
            pr_poly,
            Presence::new(&off_guide.id, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([guide, mover, poly, off_guide]);

        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        ed.viewport_mut().zoom = 40.0;
        ed.set_canvas_size(900.0, 700.0); // visible world [0..22.5] x [0..17.5]

        let u35 = Vec2::new(rot35.cos(), rot35.sin());
        let n35 = Vec2::new(-rot35.sin(), rot35.cos());

        // 1. Forming a Free-Draw room: enable ONLY Parallel -> snaps strictly parallel to 35° wall
        //    AND highlights the exact 35° edge!
        let mut par_only = SnapOptions::none();
        par_only.parallel = true;
        let settings_par = AppSettings {
            snap: true,
            grid: false,
            snap_options: par_only,
            ..AppSettings::default()
        };
        ed.set_tool(Tool::FreeDraw);
        let start_fd = Vec2::new(10.0, 2.0);
        let (sx, sy) = ed.viewport().w2s(start_fd);
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings_par);
        ed.pointer_up();
        // Aim 3.5m along u35 with 0.05m perpendicular error -> must snap strictly parallel to u35!
        let raw_par = Vec2::new(
            start_fd.x + 3.5 * u35.x + 0.05 * n35.x,
            start_fd.y + 3.5 * u35.y + 0.05 * n35.y,
        );
        let (mx, my) = ed.viewport().w2s(raw_par);
        ed.pointer_move(f64::from(mx), f64::from(my), &settings_par);
        let hit = ed.active_snaps.first().expect("Expected Parallel snap hit");
        assert_eq!(hit.kind, SnapKind::Parallel);
        assert!(
            hit.highlight_edge.is_some(),
            "Parallel snap MUST highlight the reference edge!"
        );
        let seg_v = Vec2::new(hit.point.x - start_fd.x, hit.point.y - start_fd.y);
        assert!(
            (seg_v.x * u35.y - seg_v.y * u35.x).abs() < 1e-6,
            "Snapped segment must be strictly parallel to 35° wall"
        );

        // 2. Toggle Parallel OFF and Perpendicular ON -> aim 3.0m along n35 -> snaps strictly ⊥
        //    to the 35° wall AND highlights that exact edge!
        let mut perp_only = SnapOptions::none();
        perp_only.perpendicular = true;
        let settings_perp = AppSettings {
            snap: true,
            grid: false,
            snap_options: perp_only,
            ..AppSettings::default()
        };
        let raw_perp = Vec2::new(
            start_fd.x + 3.0 * n35.x + 0.04 * u35.x,
            start_fd.y + 3.0 * n35.y + 0.04 * u35.y,
        );
        let (px, py) = ed.viewport().w2s(raw_perp);
        ed.pointer_move(f64::from(px), f64::from(py), &settings_perp);
        let hit_p = ed.active_snaps.first().expect("Expected Perpendicular snap hit");
        assert_eq!(hit_p.kind, SnapKind::Perpendicular);
        assert!(
            hit_p.highlight_edge.is_some(),
            "Perpendicular snap MUST highlight the reference edge!"
        );
        let seg_p = Vec2::new(hit_p.point.x - start_fd.x, hit_p.point.y - start_fd.y);
        assert!(
            (seg_p.x * u35.x + seg_p.y * u35.y).abs() < 1e-6,
            "Snapped segment must be strictly perpendicular to 35° wall"
        );
        ed.cancel_free_draw();

        // 3. Dragging an entire ROOM (`DragGesture::Move`) parallel to 35° wall -> snaps & highlights!
        ed.set_tool(Tool::Select);
        ed.select_presence(&pr_mover_id, false);
        let (m0x, m0y) = ed.viewport().w2s(Vec2::new(11.0, 9.0));
        let drag_par = Vec2::new(
            11.0 + 3.0 * u35.x + 0.04 * n35.x,
            9.0 + 3.0 * u35.y + 0.04 * n35.y,
        );
        let (m1x, m1y) = ed.viewport().w2s(drag_par);
        ed.pointer_down(f64::from(m0x), f64::from(m0y), false, false, &settings_par);
        ed.pointer_move(f64::from(m1x), f64::from(m1y), &settings_par);
        let hit_rm = ed.active_snaps.first().expect("Room drag should trigger Parallel snap");
        assert_eq!(hit_rm.kind, SnapKind::Parallel);
        assert!(hit_rm.highlight_edge.is_some());
        ed.cancel_gesture();

        // 4. Dragging a Free-Draw VERTEX perpendicular to 35° wall -> snaps & highlights!
        ed.select_presence(&pr_poly_id, false);
        assert!(ed.enter_poly_vertex_edit(&poly_id));
        let h_v1 = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Vertex(1))
            .unwrap();
        let (vsx, vsy) = ed.viewport().w2s(h_v1.pos);
        // Drag v1 from (4,10) so edge v0(0,10)->v1 is perpendicular to 35° wall!
        let v_target = Vec2::new(
            0.0 + 3.5 * n35.x + 0.03 * u35.x,
            10.0 + 3.5 * n35.y + 0.03 * u35.y,
        );
        let (vtx, vty) = ed.viewport().w2s(v_target);
        ed.pointer_down(f64::from(vsx), f64::from(vsy), false, false, &settings_perp);
        ed.pointer_move(f64::from(vtx), f64::from(vty), &settings_perp);
        let hit_v = ed
            .active_snaps
            .first()
            .expect("Vertex drag should trigger Perpendicular snap");
        assert_eq!(hit_v.kind, SnapKind::Perpendicular);
        assert!(hit_v.highlight_edge.is_some());
        ed.cancel_gesture();

        // 5. Off-screen 22° wall MUST NOT trigger Parallel snap!
        let rot22 = 22.0_f64.to_radians();
        let u22 = Vec2::new(rot22.cos(), rot22.sin());
        ed.select_presence(&pr_mover_id, false);
        let drag_22 = Vec2::new(11.0 + 3.0 * u22.x, 9.0 + 3.0 * u22.y);
        let (o1x, o1y) = ed.viewport().w2s(drag_22);
        ed.pointer_down(f64::from(m0x), f64::from(m0y), false, false, &settings_par);
        ed.pointer_move(f64::from(o1x), f64::from(o1y), &settings_par);
        assert!(
            ed.active_snaps.is_empty(),
            "Off-screen 22° wall must NOT trigger Parallel snap, got {:?}",
            ed.active_snaps
        );
        ed.cancel_gesture();

        // 6. Individual SnapOptions toggle & JSON persistence round-trip (including legacy settings.json!)
        let mut opts = SnapOptions::all();
        opts.toggle(SnapOptionKind::Perpendicular);
        opts.toggle(SnapOptionKind::Midpoint);
        assert!(!opts.perpendicular && !opts.midpoint && opts.parallel && opts.vertex);
        let s = AppSettings {
            snap_options: opts,
            ..AppSettings::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        let parsed: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.snap_options, opts);
        let legacy: AppSettings = serde_json::from_str(r#"{"snap":true,"grid":true}"#).unwrap();
        assert_eq!(legacy.snap_options, SnapOptions::all());
    }

    #[test]
    fn edge_case_showcase_projects_validate_and_export_cleanly() {
        use crate::export::{render_pdf, render_png, render_svg, ExportOptions};
        use crate::geometry::walls_collinearity_error;
        use crate::model::edge_case_showcase_projects;

        let projects = edge_case_showcase_projects();
        assert_eq!(projects.len(), 4);
        let settings = AppSettings::default();
        let opts = ExportOptions::default();

        for proj in &projects {
            proj.validate()
                .unwrap_or_else(|e| panic!("Project '{}' failed validation: {e}", proj.name));
            // Every glue across every edge-case project must be strictly collinear!
            for g in &proj.glues {
                let ea = proj.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
                let eb = proj.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
                let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
                assert!(
                    cross < 1e-6 && dist < 1e-6,
                    "Glue in '{}' not collinear: cross={cross} dist={dist}",
                    proj.name
                );
            }
            // Every floor renders cleanly to SVG, PNG, and PDF!
            for fl in &proj.floors {
                let svg = render_svg(proj, &fl.id, &settings, &opts).unwrap();
                assert!(!svg.contains("NaN"));
                let png = render_png(proj, &fl.id, &settings, &opts).unwrap();
                assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
                let pdf = render_pdf(proj, &fl.id, &settings, &opts).unwrap();
                assert!(pdf.starts_with(b"%PDF-"));
            }
        }

        // Verify Edge Case 3 Left Bay L-room Pass 2 actually works live!
        let mut ed3 = EditorState::open(projects[2].clone());
        let gal_id = ed3
            .project
            .footprints
            .iter()
            .find(|f| f.label == "Locked Gallery (L)")
            .unwrap()
            .id
            .clone();
        assert!(ed3.set_area_target(&gal_id, 18.0).is_ok());
        assert!((ed3.project.footprint(&gal_id).unwrap().geometry.area() - 18.0).abs() < AREA_EPS);
    }

    #[test]
    fn edge_case_1_option_a_remove_poly_vertex_auto_solves_and_rejects_overconstrained() {
        use crate::geometry::walls_collinearity_error;
        use crate::model::{edge_case_showcase_projects, VertexLock, WallRef};

        // 1. Live Pentagon Atrium from Edge Case 1 showcase:
        //    Base v0=(0,4), v1=(6,4) Fixed; eaves v2=(6,1), v4=(0,1) AxisY; peak v3=(3,-1) Unlocked.
        //    Locked area = 24.0 m². Removing peak v3 drops raw area to 18.0 m², so Option A
        //    auto-solves the remaining 4 vertices -> eaves rise along AxisY to y = 0.0 (exact 24.0 m²)!
        let ec1 = edge_case_showcase_projects().into_iter().next().unwrap();
        let mut ed = EditorState::open(ec1);
        let atrium_id = ed
            .project
            .footprints
            .iter()
            .find(|f| f.label == "Pentagon Atrium")
            .unwrap()
            .id
            .clone();
        assert!((ed.project.footprint(&atrium_id).unwrap().geometry.area() - 24.0).abs() < AREA_EPS);

        let toast = ed
            .remove_poly_vertex(&atrium_id, 3)
            .expect("Option A should auto-solve remaining vertices to preserve 24.0 m²");
        assert!(toast.message.contains("preserve locked area"));
        let fp_after = ed.project.footprint(&atrium_id).unwrap();
        assert!((fp_after.geometry.area() - 24.0).abs() < AREA_EPS);
        assert!(ed.live_drift.is_none());
        if let ShapeGeometry::Poly { pts } = &fp_after.geometry {
            assert_eq!(pts.len(), 4);
            assert!(pts[0].dist(Vec2::new(0.0, 4.0)) < 1e-6, "Fixed v0 must stay put");
            assert!(pts[1].dist(Vec2::new(6.0, 4.0)) < 1e-6, "Fixed v1 must stay put");
            assert!((pts[2].x - 6.0).abs() < 1e-6 && pts[2].y.abs() < 1e-6, "AxisY v2 -> (6,0), got {:?}", pts[2]);
            assert!(pts[3].x.abs() < 1e-6 && pts[3].y.abs() < 1e-6, "AxisY v3 -> (0,0), got {:?}", pts[3]);
        } else {
            panic!("Expected Poly");
        }

        // Undo cleanly restores all 5 vertices & 5 vertex locks!
        ed.undo();
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&atrium_id).unwrap().geometry {
            assert_eq!(pts.len(), 5);
        }

        // 2. Over-constrained case: lock all remaining vertices Fixed -> Option A MUST reject cleanly!
        for vi in [0, 1, 2, 4] {
            ed.set_vertex_lock(&atrium_id, vi, VertexLock::Fixed);
        }
        let before_reject = ed.project.footprint(&atrium_id).unwrap().geometry.clone();
        assert!(
            ed.remove_poly_vertex(&atrium_id, 3).is_err(),
            "Removing peak when all remaining vertices are Fixed must be rejected"
        );
        assert_eq!(ed.project.footprint(&atrium_id).unwrap().geometry, before_reject);

        // 3. Surviving glued wall on a locked polygon stays strictly collinear during Option A removal!
        let mut proj = Project::new_empty("GluedPolyRemoveVertex");
        let mut poly = Footprint::new(
            "GluedPent",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(0.0, 4.0),
                    Vec2::new(6.0, 4.0),
                    Vec2::new(6.0, 1.0),
                    Vec2::new(3.0, -1.0),
                    Vec2::new(0.0, 1.0),
                ],
            },
        );
        poly.area_lock = true;
        poly.area_target = Some(24.0);
        poly.vertex_locks = vec![
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::Unlocked,
            VertexLock::Unlocked,
            VertexLock::Unlocked,
        ];
        let base_room = Footprint::new(
            "South Anchor",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 4.0,
                w: 6.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        let pid = poly.id.clone();
        let bid = base_room.id.clone();
        proj.floors[0].rooms.extend([
            Presence::new(&pid, PresenceRole::Occupied),
            Presence::new(&bid, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([poly, base_room]);
        let mut ed2 = EditorState::open(proj);
        // Glue edge 0 (base v0->v1) to South Anchor's North wall (0)
        ed2.glue_walls(
            WallRef { fp_id: pid.clone(), edge_index: 0 },
            WallRef { fp_id: bid.clone(), edge_index: 0 },
        )
        .unwrap();
        ed2.remove_poly_vertex(&pid, 3).unwrap();
        assert!((ed2.project.footprint(&pid).unwrap().geometry.area() - 24.0).abs() < AREA_EPS);
        let ea = ed2.project.footprint(&pid).unwrap().geometry.wall_edge(0).unwrap();
        let eb = ed2.project.footprint(&bid).unwrap().geometry.wall_edge(0).unwrap();
        let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
        assert!(cross < 1e-6 && dist < 1e-6, "Surviving glue must stay strictly collinear");
    }

    #[test]
    fn edge_case_2_glued_locked_rect_compensates_via_free_opposite_wall_and_blocks_when_both_glued() {
        use crate::geometry::walls_collinearity_error;
        use crate::model::{edge_case_showcase_projects, WallRef};

        let ec2 = edge_case_showcase_projects().into_iter().nth(1).unwrap();
        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(ec2);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 120.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Floor 1: Living West (x=0..5) <-> Locked Kitchen (x=5..10, y=3..6, area=15) <-> Pantry North (y=0..3).
        //    South wall of Locked Kitchen is FREE!
        //    Dragging the purple West seam at (5.0, 4.5) right to x = 6.0 shrinks Kitchen width 5 -> 4,
        //    moves Kitchen's FREE South wall down to y = 6.75 (h = 3.75, exact 15.0 m²), and keeps
        //    North wall strictly glued to Pantry North at y = 3.0!
        let lw_id = ed.project.footprints.iter().find(|f| f.label == "Living West").unwrap().id.clone();
        let kc_id = ed.project.footprints.iter().find(|f| f.label == "Locked Kitchen").unwrap().id.clone();
        let pn_id = ed.project.footprints.iter().find(|f| f.label == "Pantry North").unwrap().id.clone();
        let pantry_before = ed.project.footprint(&pn_id).unwrap().geometry.clone();

        let (sx, sy) = ed.viewport().w2s(Vec2::new(5.0, 4.5));
        let (tx, ty) = ed.viewport().w2s(Vec2::new(6.0, 4.5));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "Free South wall must compensate cleanly, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();

        if let ShapeGeometry::Rect { x, y, w, h, .. } = ed.project.footprint(&kc_id).unwrap().geometry {
            assert!((x - 6.0).abs() < 1e-6);
            assert!((w - 4.0).abs() < 1e-6);
            assert!((y - 3.0).abs() < 1e-6, "North wall must stay glued at y=3.0, got {y}");
            assert!((h - 3.75).abs() < 1e-6, "South wall must compensate to h=3.75, got {h}");
            assert!((w * h - 15.0).abs() < AREA_EPS);
        }
        if let ShapeGeometry::Rect { w, .. } = ed.project.footprint(&lw_id).unwrap().geometry {
            assert!((w - 6.0).abs() < 1e-6);
        }
        assert_eq!(ed.project.footprint(&pn_id).unwrap().geometry, pantry_before);
        // Verify both glues remain strictly collinear
        for g in &ed.project.glues {
            let ea = ed.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
            let eb = ed.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
            let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
            assert!(cross < 1e-6 && dist < 1e-6);
        }

        // 2. Floor 2 (Control): West + North + South ALL glued on Boxed Kitchen -> dragging West seam MUST block!
        let fl2_id = ed.project.floors[1].id.clone();
        ed.switch_floor(&fl2_id);
        let k2_id = ed.project.footprints.iter().find(|f| f.label == "Boxed Kitchen").unwrap().id.clone();
        let k2_before = ed.project.footprint(&k2_id).unwrap().geometry.clone();
        let (sx2, sy2) = ed.viewport().w2s(Vec2::new(5.0, 4.5));
        let (tx2, ty2) = ed.viewport().w2s(Vec2::new(6.0, 4.5));
        ed.pointer_down(f64::from(sx2), f64::from(sy2), false, false, &settings);
        ed.pointer_move(f64::from(tx2), f64::from(ty2), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|m| m.contains("Boxed Kitchen")),
            "Expected locked-area warning when both North & South are glued, got {:?}",
            ed.glue_drag_warning
        );
        ed.pointer_up();
        assert_eq!(ed.project.footprint(&k2_id).unwrap().geometry, k2_before);

        // 3. Rotated 30° glued locked Rect with 1 ortho wall glued -> free opposite wall compensates cleanly!
        let mut proj30 = Project::new_empty("Rot30EdgeCase2");
        let ang = 30.0_f64.to_radians();
        let u = Vec2::new(ang.cos(), ang.sin());
        let v = Vec2::new(-ang.sin(), ang.cos());
        let c_mid = Vec2::new(5.0, 5.0);
        let c_west = Vec2::new(c_mid.x - u.x * 4.0, c_mid.y - u.y * 4.0);
        let c_north = Vec2::new(c_mid.x - v.x * 3.0, c_mid.y - v.y * 3.0);
        let r_west = Footprint::new(
            "RotWest",
            ShapeGeometry::Rect { x: c_west.x - 2.0, y: c_west.y - 1.5, w: 4.0, h: 3.0, rotation: ang },
        );
        let mut r_mid = Footprint::new(
            "RotLocked",
            ShapeGeometry::Rect { x: c_mid.x - 2.0, y: c_mid.y - 1.5, w: 4.0, h: 3.0, rotation: ang },
        );
        r_mid.area_lock = true;
        r_mid.area_target = Some(12.0);
        let r_north = Footprint::new(
            "RotNorth",
            ShapeGeometry::Rect { x: c_north.x - 2.0, y: c_north.y - 1.5, w: 4.0, h: 3.0, rotation: ang },
        );
        let rw_id = r_west.id.clone();
        let rm_id = r_mid.id.clone();
        let rn_id = r_north.id.clone();
        proj30.floors[0].rooms.extend([
            Presence::new(&rw_id, PresenceRole::Occupied),
            Presence::new(&rm_id, PresenceRole::Occupied),
            Presence::new(&rn_id, PresenceRole::Occupied),
        ]);
        proj30.footprints.extend([r_west, r_mid, r_north]);
        let mut ed30 = EditorState::open(proj30);
        ed30.viewport_mut().pan_x = 120.0;
        ed30.viewport_mut().pan_y = 120.0;
        ed30.viewport_mut().zoom = 40.0;
        ed30.glue_walls(WallRef { fp_id: rw_id.clone(), edge_index: 1 }, WallRef { fp_id: rm_id.clone(), edge_index: 3 }).unwrap();
        ed30.glue_walls(WallRef { fp_id: rn_id.clone(), edge_index: 2 }, WallRef { fp_id: rm_id.clone(), edge_index: 0 }).unwrap();
        let seam_e = ed30.project.footprint(&rm_id).unwrap().geometry.wall_edge(3).unwrap();
        let seam_mid = Vec2::new((seam_e.0.x + seam_e.1.x) * 0.5, (seam_e.0.y + seam_e.1.y) * 0.5);
        let target_pt = Vec2::new(seam_mid.x + u.x * 1.0, seam_mid.y + u.y * 1.0);
        let (rx0, ry0) = ed30.viewport().w2s(seam_mid);
        let (rx1, ry1) = ed30.viewport().w2s(target_pt);
        ed30.pointer_down(f64::from(rx0), f64::from(ry0), false, false, &settings);
        ed30.pointer_move(f64::from(rx1), f64::from(ry1), &settings);
        assert!(ed30.glue_drag_warning.is_none());
        ed30.pointer_up();
        assert!((ed30.project.footprint(&rm_id).unwrap().geometry.area() - 12.0).abs() < AREA_EPS);
        for g in &ed30.project.glues {
            let ea = ed30.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
            let eb = ed30.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
            let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
            assert!(cross < 1e-6 && dist < 1e-6);
        }
    }

    #[test]
    fn edge_case_3_poly_tri_area_target_respects_manual_locks_and_pushes_auto_locks() {
        use crate::geometry::walls_collinearity_error;
        use crate::model::{edge_case_showcase_projects, VertexLock, WallRef};

        let ec3 = edge_case_showcase_projects().into_iter().nth(2).unwrap();
        let mut ed = EditorState::open(ec3);

        let vault_id = ed.project.footprints.iter().find(|f| f.label == "Locked Vault (Poly)").unwrap().id.clone();
        let buf_id = ed.project.footprints.iter().find(|f| f.label == "Flexible Buffer").unwrap().id.clone();
        let sun_id = ed.project.footprints.iter().find(|f| f.label.starts_with("Sunroom")).unwrap().id.clone();
        let ter_id = ed.project.footprints.iter().find(|f| f.label == "Terrace").unwrap().id.clone();

        // 1. MANUAL locks on `Locked Vault (Poly)` MUST stay 100% locked — Pass 2 MUST reject!
        let vault_before = ed.project.footprint(&vault_id).unwrap().geometry.clone();
        let buf_before = ed.project.footprint(&buf_id).unwrap().geometry.clone();
        assert!(
            ed.set_area_target(&vault_id, 22.0).is_err(),
            "Manually locked Poly vertices MUST stay 100% locked"
        );
        assert_eq!(ed.project.footprint(&vault_id).unwrap().geometry, vault_before);
        assert_eq!(ed.project.footprint(&buf_id).unwrap().geometry, buf_before);

        // 2. AUTO locks on `Sunroom (Tri)` MAY be overwritten — Pass 2 pushes Terrace & hits exact 9.0 m²!
        //    First verify the kill switch (`allow_glued_wall_fallback = false`) still blocks it:
        assert!(ed.set_area_target_with_fallback(&sun_id, 9.0, false).is_err());
        //    Now with fallback enabled (default):
        let toast = ed
            .set_area_target(&sun_id, 9.0)
            .expect("Auto-locked glued Tri must push Terrace in Pass 2");
        assert!(toast.is_some());
        assert!((ed.project.footprint(&sun_id).unwrap().geometry.area() - 9.0).abs() < AREA_EPS);
        // Terrace North wall moved down cleanly and stays strictly collinear with Sunroom base!
        let ea = ed.project.footprint(&sun_id).unwrap().geometry.wall_edge(0).unwrap();
        let eb = ed.project.footprint(&ter_id).unwrap().geometry.wall_edge(0).unwrap();
        let (cross, dist) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
        assert!(cross < 1e-6 && dist < 1e-6);
        assert!(ea.0.y > 10.2, "Sunroom glued base should have pushed down into Terrace");
        // Single Undo step restores BOTH Sunroom and Terrace cleanly!
        ed.undo();
        assert!((ed.project.footprint(&sun_id).unwrap().geometry.area() - 6.0).abs() < AREA_EPS);

        // 3. Mixed manual + auto locks on a glued Poly:
        //    v0, v3, v4 are MANUALLY Fixed (MUST NOT move!), while glued wall endpoints v1 & v2 are
        //    AUTO Fixed (touching Flexible Buffer corners -> MAY be overwritten & pushed!).
        let mut proj = Project::new_empty("MixedManualAutoPoly");
        let mut mixed = Footprint::new(
            "MixedVault",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(0.0, 0.0), // v0: manual Fixed
                    Vec2::new(4.0, 0.0), // v1: auto Fixed (on glued East wall)
                    Vec2::new(4.0, 4.0), // v2: auto Fixed (on glued East wall)
                    Vec2::new(0.0, 4.0), // v3: manual Fixed
                    Vec2::new(-1.0, 2.0), // v4: manual Fixed
                ],
            },
        );
        mixed.area_lock = true;
        mixed.area_target = Some(18.0);
        mixed.vertex_locks = vec![VertexLock::Fixed; 5];
        mixed.vertex_locks_manual = vec![true, false, false, true, true];
        let neighbor = Footprint::new(
            "FlexRoom",
            ShapeGeometry::Rect {
                x: 4.0,
                y: 0.0,
                w: 3.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let mid = mixed.id.clone();
        let nid = neighbor.id.clone();
        proj.floors[0].rooms.extend([
            Presence::new(&mid, PresenceRole::Occupied),
            Presence::new(&nid, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([mixed, neighbor]);
        let mut edm = EditorState::open(proj);
        edm.glue_walls(
            WallRef { fp_id: mid.clone(), edge_index: 1 },
            WallRef { fp_id: nid.clone(), edge_index: 3 },
        )
        .unwrap();

        // Target 22.0 m² -> moves ONLY auto-locked edge 1 right from x=4 to x=5, pushing FlexRoom!
        edm.set_area_target(&mid, 22.0).unwrap();
        let m_after = edm.project.footprint(&mid).unwrap();
        assert!((m_after.geometry.area() - 22.0).abs() < AREA_EPS);
        if let ShapeGeometry::Poly { pts } = &m_after.geometry {
            assert!(pts[0].dist(Vec2::new(0.0, 0.0)) < 1e-6, "Manual Fixed v0 must NOT move");
            assert!(pts[3].dist(Vec2::new(0.0, 4.0)) < 1e-6, "Manual Fixed v3 must NOT move");
            assert!(pts[4].dist(Vec2::new(-1.0, 2.0)) < 1e-6, "Manual Fixed v4 must NOT move");
            assert!((pts[1].x - 5.0).abs() < 1e-6 && pts[1].y.abs() < 1e-6);
            assert!((pts[2].x - 5.0).abs() < 1e-6 && (pts[2].y - 4.0).abs() < 1e-6);
        }
        // Manual lock flags remain 100% preserved!
        assert!(m_after.is_vertex_lock_manual(0));
        assert!(m_after.is_vertex_lock_manual(3));
        assert!(m_after.is_vertex_lock_manual(4));
        if let ShapeGeometry::Rect { x, w, .. } = edm.project.footprint(&nid).unwrap().geometry {
            assert!((x - 5.0).abs() < 1e-6 && (w - 2.0).abs() < 1e-6);
        }
    }

    #[test]
    fn rotation_snapping_works_for_both_rotate_handle_and_three_click_rotate_tool() {
        use crate::model::SnapOptions;
        use crate::snap::SnapKind;

        let mut proj = Project::new_empty("RotationSnapE2E");
        let ang35 = 35.0_f64.to_radians();
        let wing = Footprint::new(
            "35° Wing",
            ShapeGeometry::Rect {
                x: 10.0,
                y: 0.0,
                w: 6.0,
                h: 2.0,
                rotation: ang35,
            },
        );
        // Crossing pair forming an exact visible intersection at (5.0, 1.0)
        let cross_h = Footprint::new(
            "CrossH",
            ShapeGeometry::Rect {
                x: 2.0,
                y: 1.0,
                w: 6.0,
                h: 0.6,
                rotation: 0.0,
            },
        );
        let cross_v = Footprint::new(
            "CrossV",
            ShapeGeometry::Rect {
                x: 5.0,
                y: -1.0,
                w: 0.6,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let studio = Footprint::new(
            "Studio",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 6.0,
                w: 4.0,
                h: 2.0,
                rotation: 0.0,
            },
        );
        let studio_id = studio.id.clone();
        let pr_studio = Presence::new(&studio_id, PresenceRole::Occupied);
        let pr_studio_id = pr_studio.id.clone();
        proj.floors[0].rooms.extend([
            Presence::new(&wing.id, PresenceRole::Occupied),
            Presence::new(&cross_h.id, PresenceRole::Occupied),
            Presence::new(&cross_v.id, PresenceRole::Occupied),
            pr_studio,
        ]);
        proj.footprints.extend([wing, cross_h, cross_v, studio]);

        let settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            snap_options: SnapOptions::all(),
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.canvas_size = Some((1200.0, 800.0));
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 140.0;
        ed.viewport_mut().zoom = 40.0;

        // --- PART A: Rotate Handle (`DragGesture::Rotate`) ---
        ed.select_presence(&pr_studio_id, false);
        let h_rot = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::Rotate)
            .unwrap();
        let pivot = ed.project.footprint(&studio_id).unwrap().geometry.rotation_pivot(); // (2.0, 7.0)
        let (hx, hy) = ed.viewport().w2s(h_rot.pos);
        ed.pointer_down(f64::from(hx), f64::from(hy), false, false, &settings);

        // 1. Drag near 35° (33.5°): snaps Parallel (`//`) to 35° Wing and highlights its edge!
        let near_35 = -std::f64::consts::FRAC_PI_2 + 33.5_f64.to_radians();
        let p_35 = Vec2::new(pivot.x + near_35.cos() * 3.2, pivot.y + near_35.sin() * 3.2);
        let (tx, ty) = ed.viewport().w2s(p_35);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        let rot_after_35 = ed.project.footprint(&studio_id).unwrap().geometry.rotation();
        assert!(
            (rot_after_35 - ang35).abs() < 1e-4,
            "Rotate handle should snap Parallel to 35° Wing, got {}°",
            rot_after_35.to_degrees()
        );
        let hit_35 = ed.active_snaps.first().expect("Expected Parallel snap hit");
        assert!(
            matches!(hit_35.kind, SnapKind::Parallel | SnapKind::Perpendicular)
                && hit_35.highlight_edge.is_some()
        );

        // 2. Drag pointer directly onto the Intersection (5.0, 1.0) (with 0.04m offset):
        //    pointer OSNAP steers the rotation handle ray directly through (5.0, 1.0)!
        let expected_int_ang = (1.0 - pivot.y).atan2(5.0 - pivot.x) - (-std::f64::consts::FRAC_PI_2);
        let (ix, iy) = ed.viewport().w2s(Vec2::new(5.04, 1.03));
        ed.pointer_move(f64::from(ix), f64::from(iy), &settings);
        let hit_int = ed.active_snaps.first().expect("Expected Intersection pointer snap during Rotate Handle");
        assert_eq!(hit_int.kind, SnapKind::Intersection);
        let rot_int = ed.project.footprint(&studio_id).unwrap().geometry.rotation();
        assert!(
            ((rot_int - expected_int_ang).rem_euclid(std::f64::consts::TAU)).min(
                (expected_int_ang - rot_int).rem_euclid(std::f64::consts::TAU)
            ) < 1e-4,
            "Rotate handle should aim ray directly through Intersection (5,1)"
        );

        // 3. Holding Shift forces hard 45° even if global Snap is OFF!
        ed.shift_held = true;
        let settings_nosnap = AppSettings {
            snap: false,
            ..settings.clone()
        };
        let near_38 = -std::f64::consts::FRAC_PI_2 + 38.0_f64.to_radians();
        let p_38 = Vec2::new(pivot.x + near_38.cos() * 3.2, pivot.y + near_38.sin() * 3.2);
        let (sx38, sy38) = ed.viewport().w2s(p_38);
        ed.pointer_move(f64::from(sx38), f64::from(sy38), &settings_nosnap);
        assert!(
            (ed.project.footprint(&studio_id).unwrap().geometry.rotation() - 45.0_f64.to_radians()).abs() < 1e-4,
            "Shift must hard-snap 45° even with Snap OFF"
        );
        ed.shift_held = false;

        // 4. Holding Alt bypasses all rotation snapping cleanly!
        ed.alt_held = true;
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(ed.active_snaps.is_empty());
        assert!(
            (ed.project.footprint(&studio_id).unwrap().geometry.rotation() - 33.5_f64.to_radians()).abs() < 1e-3,
            "Alt must bypass rotation snapping"
        );
        ed.alt_held = false;
        ed.cancel_gesture();

        // --- PART B: 3-Click Rotate Tool (`Tool::Rotate`) ---
        ed.select_presence(&pr_studio_id, false);
        ed.set_tool(Tool::Rotate);
        // Click 1: pivot = Studio top-left (0, 6)
        let (p1x, p1y) = ed.viewport().w2s(Vec2::new(0.0, 6.0));
        ed.pointer_down(f64::from(p1x), f64::from(p1y), false, false, &settings);
        ed.pointer_up();
        // Click 2: ref ray = Studio top-right (4, 6) (ref_angle = 0°)
        let (p2x, p2y) = ed.viewport().w2s(Vec2::new(4.0, 6.0));
        ed.pointer_down(f64::from(p2x), f64::from(p2y), false, false, &settings);
        ed.pointer_up();

        // Move near 36.2° -> snaps Parallel (`//`) to 35° Wing and highlights reference edge!
        let near_36 = 36.2_f64.to_radians();
        let p_t36 = Vec2::new(near_36.cos() * 4.5, 6.0 + near_36.sin() * 4.5);
        let (m36x, m36y) = ed.viewport().w2s(p_t36);
        ed.pointer_move(f64::from(m36x), f64::from(m36y), &settings);
        assert!(
            (ed.project.footprint(&studio_id).unwrap().geometry.rotation() - ang35).abs() < 1e-4,
            "3-click Rotate tool should snap Parallel to 35° Wing"
        );
        assert!(ed.active_snaps.first().is_some_and(|h| h.highlight_edge.is_some()));

        // Move pointer near CrossH corner (2.0, 1.0) -> pointer snaps directly onto Vertex (2.0, 1.0)!
        let (vx, vy) = ed.viewport().w2s(Vec2::new(2.03, 1.03));
        ed.pointer_move(f64::from(vx), f64::from(vy), &settings);
        let hit_v = ed.active_snaps.first().expect("3-click Rotate should snap ray to Vertex (2,1)");
        assert_eq!(hit_v.kind, SnapKind::Vertex);
        assert!(hit_v.point.dist(Vec2::new(2.0, 1.0)) < 1e-6);

        // Confirm Click 3 -> commits cleanly!
        ed.pointer_down(f64::from(vx), f64::from(vy), false, false, &settings);
        ed.pointer_up();
        assert!(ed.rotate_draft.is_none());
        assert_eq!(ed.tool, Tool::Select);
        let got_v_ang = ed.project.footprint(&studio_id).unwrap().geometry.rotation();
        let expected_v_ang = (1.0_f64 - 6.0).atan2(2.0 - 0.0);
        let ang_err = (got_v_ang - expected_v_ang)
            .rem_euclid(std::f64::consts::TAU)
            .min((expected_v_ang - got_v_ang).rem_euclid(std::f64::consts::TAU));
        assert!(
            ang_err < 1e-4,
            "3-click Rotate commit angle mismatch: got {}° expected {}°",
            got_v_ang.to_degrees(),
            expected_v_ang.to_degrees()
        );

        // --- PART C: Swept corner snap onto a visible target vertex ---
        // Undo back to Studio at 0° (x=0..4, y=6..8, pivot=(0,6), top-right corner radius r=4.0).
        // Add a small marker room whose vertex sits at (0 + 4*cos(22°), 6 + 4*sin(22°)).
        ed.undo();
        let target_rad = 22.0_f64.to_radians();
        let swept_target = Vec2::new(4.0 * target_rad.cos(), 6.0 + 4.0 * target_rad.sin());
        let marker = Footprint::new(
            "SweptMarker",
            ShapeGeometry::Rect {
                x: swept_target.x,
                y: swept_target.y,
                w: 1.5,
                h: 1.5,
                rotation: 0.0,
            },
        );
        let m_id = marker.id.clone();
        ed.project.floors[0]
            .rooms
            .push(Presence::new(&m_id, PresenceRole::Occupied));
        ed.project.footprints.push(marker);
        // Disable Parallel/Perpendicular temporarily so swept-corner snap is isolated cleanly!
        let mut corner_opts = SnapOptions::none();
        corner_opts.vertex = true;
        let settings_corner = AppSettings {
            snap: true,
            grid: false,
            snap_options: corner_opts,
            ..AppSettings::default()
        };
        ed.select_presence(&pr_studio_id, false);
        ed.set_tool(Tool::Rotate);
        ed.pointer_down(f64::from(p1x), f64::from(p1y), false, false, &settings_corner);
        ed.pointer_up();
        ed.pointer_down(f64::from(p2x), f64::from(p2y), false, false, &settings_corner);
        ed.pointer_up();
        // Put cursor far from swept_target (r = 7.5m along 22.5°) so pointer itself does NOT snap to vertex,
        // while Studio's top-right corner (at r = 4.0m) sweeps right onto `swept_target`!
        let near_22 = 22.5_f64.to_radians();
        let far_ptr = Vec2::new(7.5 * near_22.cos(), 6.0 + 7.5 * near_22.sin());
        let (fpx, fpy) = ed.viewport().w2s(far_ptr);
        ed.pointer_move(f64::from(fpx), f64::from(fpy), &settings_corner);
        let got_swept = ed.project.footprint(&studio_id).unwrap().geometry.rotation();
        assert!(
            (got_swept - target_rad).abs() < 1e-4,
            "Swept corner should lock onto target vertex at 22.0°, got {}°",
            got_swept.to_degrees()
        );
        let hit_sw = ed.active_snaps.first().expect("Expected swept corner Vertex snap hit");
        assert_eq!(hit_sw.kind, SnapKind::Vertex);
        assert!(hit_sw.point.dist(swept_target) < 1e-6);
        ed.cancel_rotate_tool();
    }

    #[test]
    fn intersection_osnap_detects_crossings_t_junctions_and_extension_intersections() {
        use crate::geometry::SnapProvider;
        use crate::model::{SnapOptionKind, SnapOptions};
        use crate::snap::{SnapContext, SnapKind};

        let mut proj = Project::new_empty("IntersectionOsnapTest");
        // Room A (horizontal bar: x=0..6, y=2..3) & Room B (vertical bar: x=2..3, y=0..6)
        // Cross cleanly at 4 physical intersections: (2,2), (3,2), (2,3), (3,3)!
        let room_a = Footprint::new(
            "BarH",
            ShapeGeometry::Rect { x: 0.0, y: 2.0, w: 6.0, h: 1.0, rotation: 0.0 },
        );
        let room_b = Footprint::new(
            "BarV",
            ShapeGeometry::Rect { x: 2.0, y: 0.0, w: 1.0, h: 6.0, rotation: 0.0 },
        );
        // Room C (separated at x=8..10, y=5..7) shoots extension lines crossing Room A's North line (y=2) at (8,2) & (10,2)!
        let room_c = Footprint::new(
            "ExtRoom",
            ShapeGeometry::Rect { x: 8.0, y: 5.0, w: 2.0, h: 2.0, rotation: 0.0 },
        );
        proj.floors[0].rooms.extend([
            Presence::new(&room_a.id, PresenceRole::Occupied),
            Presence::new(&room_b.id, PresenceRole::Occupied),
            Presence::new(&room_c.id, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([room_a, room_b, room_c]);
        let fl_id = proj.floors[0].id.clone();

        // 1. Physical wall crossing at (2.0, 2.0) with Intersection ON -> snaps to exact (2.0, 2.0) with SnapKind::Intersection!
        let mut opts_int_only = SnapOptions::none();
        opts_int_only.intersection = true;
        let mut ctx = SnapContext::build_full(
            &proj,
            &fl_id,
            &[],
            true,
            false,
            0.5,
            40.0,
            true,
            None,
            opts_int_only,
        );
        let p_cross = ctx.snap_point(Vec2::new(2.05, 2.04));
        assert!(p_cross.dist(Vec2::new(2.0, 2.0)) < 1e-6);
        assert_eq!(ctx.take_hits().first().unwrap().kind, SnapKind::Intersection);

        // 2. Two-extension-line intersection at (8.0, 2.0) (Room C West x=8 × Room A North y=2)
        //    requires BOTH Extension + Intersection ON -> snaps to exact (8.0, 2.0) with SnapKind::Intersection!
        let mut opts_ext_int = SnapOptions::none();
        opts_ext_int.extension = true;
        opts_ext_int.intersection = true;
        let mut ctx2 = SnapContext::build_full(
            &proj,
            &fl_id,
            &[],
            true,
            false,
            0.5,
            40.0,
            true,
            None,
            opts_ext_int,
        );
        let p_ext = ctx2.snap_point(Vec2::new(8.05, 2.05));
        assert!(p_ext.dist(Vec2::new(8.0, 2.0)) < 1e-6);
        let ext_hit = ctx2.take_hits().into_iter().next().unwrap();
        assert_eq!(ext_hit.kind, SnapKind::Intersection);
        assert_eq!(ext_hit.guides.len(), 2);

        // 3. Turn Intersection OFF (keep Extension ON) -> physical crossing (2,2) does NOT emit Intersection
        //    and extension crossing (8,2) only snaps along a single extension line (NOT locked to both)!
        let mut opts_no_int = SnapOptions::all();
        opts_no_int.intersection = false;
        opts_no_int.grid = false;
        let mut ctx3 = SnapContext::build_full(
            &proj,
            &fl_id,
            &[],
            true,
            false,
            0.5,
            40.0,
            true,
            None,
            opts_no_int,
        );
        let _ = ctx3.snap_point(Vec2::new(2.05, 2.04));
        assert!(
            ctx3.take_hits().iter().all(|h| h.kind != SnapKind::Intersection),
            "Intersection OFF must never emit SnapKind::Intersection"
        );
        let p_single_ext = ctx3.snap_point(Vec2::new(8.05, 2.04));
        assert!(
            p_single_ext.dist(Vec2::new(8.0, 2.0)) > 1e-3,
            "Without Intersection OSNAP, two extension lines must not lock simultaneously to (8,2)"
        );

        // 4. SnapOptions toggle & JSON persistence round-trip (including legacy settings.json without `intersection`)!
        let mut o = SnapOptions::all();
        assert!(o.get(SnapOptionKind::Intersection));
        o.toggle(SnapOptionKind::Intersection);
        assert!(!o.get(SnapOptionKind::Intersection));
        let s = AppSettings {
            snap_options: o,
            ..AppSettings::default()
        };
        let rt: AppSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(!rt.snap_options.intersection);
        let legacy: AppSettings =
            serde_json::from_str(r#"{"snap":true,"snap_options":{"vertex":true,"midpoint":false}}"#).unwrap();
        assert!(legacy.snap_options.intersection, "Legacy settings should default intersection=true");
        assert!(!legacy.snap_options.midpoint);
    }

    #[test]
    fn neighbor_mutations_refresh_stationary_poly_and_tri_auto_locks_preserving_manual() {
        use crate::model::VertexLock;

        let mut proj = Project::new_empty("NeighborAutoLockRefresh");
        // Stationary Free-Draw room at x=4..8, y=2..6
        let poly = Footprint::new(
            "Stationary Poly",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(4.0, 2.0),
                    Vec2::new(8.0, 2.0),
                    Vec2::new(8.0, 6.0),
                    Vec2::new(4.0, 6.0),
                ],
            },
        );
        // Neighbor starting AWAY from Poly at x=12..15, y=2..6
        let neighbor = Footprint::new(
            "Neighbor Rect",
            ShapeGeometry::Rect {
                x: 12.0,
                y: 2.0,
                w: 3.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let poly_id = poly.id.clone();
        let nb_id = neighbor.id.clone();
        let pr_nb = Presence::new(&nb_id, PresenceRole::Occupied);
        let pr_nb_id = pr_nb.id.clone();
        proj.floors[0].rooms.extend([
            Presence::new(&poly_id, PresenceRole::Occupied),
            pr_nb,
        ]);
        proj.footprints.extend([poly, neighbor]);

        let mut ed = EditorState::open(proj);
        // Manually lock vertex 0 (4,2) to AxisX — MUST NEVER be overwritten by neighbor changes!
        ed.set_vertex_lock(&poly_id, 0, VertexLock::AxisX);
        assert_eq!(ed.project.footprint(&poly_id).unwrap().vertex_lock(0), VertexLock::AxisX);
        assert_eq!(ed.project.footprint(&poly_id).unwrap().vertex_lock(1), VertexLock::Unlocked);
        assert_eq!(ed.project.footprint(&poly_id).unwrap().vertex_lock(2), VertexLock::Unlocked);

        // 1. Move neighbor flush against Poly's East edge (x=8, y=1..7 — touches interior of East wall,
        //    so Poly corners (8,2) and (8,6) lie strictly on Neighbor's West vertical wall -> auto AxisY!)
        ed.select_presence(&pr_nb_id, false);
        ed.apply_geometry_numeric(&nb_id, crate::editor::GeometryNumericEdit::RectX(8.0))
            .unwrap();
        ed.apply_geometry_numeric(&nb_id, crate::editor::GeometryNumericEdit::RectY(1.0))
            .unwrap();
        ed.apply_geometry_numeric(&nb_id, crate::editor::GeometryNumericEdit::RectH(6.0))
            .unwrap();

        let fp_after_attach = ed.project.footprint(&poly_id).unwrap();
        assert_eq!(fp_after_attach.vertex_lock(0), VertexLock::AxisX, "Manual lock must stay untouched");
        assert!(fp_after_attach.is_vertex_lock_manual(0));
        assert_eq!(
            fp_after_attach.vertex_lock(1),
            VertexLock::AxisY,
            "Stationary Poly vertex 1 touching neighbor vertical wall must auto-lock AxisY"
        );
        assert_eq!(
            fp_after_attach.vertex_lock(2),
            VertexLock::AxisY,
            "Stationary Poly vertex 2 touching neighbor vertical wall must auto-lock AxisY"
        );
        assert!(!fp_after_attach.is_vertex_lock_manual(1));

        // 2. Delete the neighbor -> stationary Poly's auto locks MUST revert to Unlocked while manual lock stays!
        ed.select_presence(&pr_nb_id, false);
        ed.delete_selected();
        let fp_after_del = ed.project.footprint(&poly_id).unwrap();
        assert_eq!(fp_after_del.vertex_lock(0), VertexLock::AxisX, "Manual lock survives neighbor deletion");
        assert_eq!(fp_after_del.vertex_lock(1), VertexLock::Unlocked, "Auto lock clears when neighbor deleted");
        assert_eq!(fp_after_del.vertex_lock(2), VertexLock::Unlocked, "Auto lock clears when neighbor deleted");

        // 3. Edge Case 11/12/13: Deterministic, layer-order-independent multi-neighbor inference
        let mut p_det = Project::new_empty("DeterministicLockInference");
        let tri = Footprint::new(
            "Center Tri",
            ShapeGeometry::Tri {
                v: [Vec2::new(5.0, 5.0), Vec2::new(9.0, 5.0), Vec2::new(5.0, 9.0)],
            },
        );
        let wall_h = Footprint::new(
            "WallH",
            ShapeGeometry::Rect { x: 2.0, y: 2.0, w: 6.0, h: 3.0, rotation: 0.0 },
        );
        let wall_v = Footprint::new(
            "WallV",
            ShapeGeometry::Rect { x: 2.0, y: 2.0, w: 3.0, h: 6.0, rotation: 0.0 },
        );
        let tri_id = tri.id.clone();
        let pr_t = Presence::new(&tri_id, PresenceRole::Occupied);
        let pr_h = Presence::new(&wall_h.id, PresenceRole::Occupied);
        let pr_v = Presence::new(&wall_v.id, PresenceRole::Occupied);
        p_det.floors[0].rooms.extend([pr_t.clone(), pr_h.clone(), pr_v.clone()]);
        p_det.footprints.extend([tri, wall_h, wall_v]);

        let mut ed_a = EditorState::open(p_det.clone());
        ed_a.refresh_active_floor_auto_vertex_locks();
        let locks_a = ed_a.project.footprint(&tri_id).unwrap().vertex_locks.clone();

        // Reverse floor room order -> inferred locks MUST be 100% identical!
        p_det.floors[0].rooms.reverse();
        let mut ed_b = EditorState::open(p_det);
        ed_b.refresh_active_floor_auto_vertex_locks();
        let locks_b = ed_b.project.footprint(&tri_id).unwrap().vertex_locks.clone();
        assert_eq!(locks_a, locks_b, "Auto vertex lock inference must be layer-order independent");
        // Vertex 0 at (5,5) lies on BOTH WallH bottom (horizontal) and WallV right (vertical) -> Fixed!
        assert_eq!(locks_a[0], VertexLock::Fixed);
    }

    #[test]
    fn free_draw_shift_right_click_snap_overrides_and_mid_between_two_points() {
        use crate::editor::FreeDrawSnapOverride;
        use crate::model::{SnapOptionKind, SnapOptions};

        let mut proj = Project::new_empty("FreeDrawOverridesM2P");
        let room_a = Footprint::new(
            "Room A",
            ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 4.0, h: 4.0, rotation: 0.0 },
        );
        let room_b = Footprint::new(
            "Room B",
            ShapeGeometry::Rect { x: 10.0, y: 0.0, w: 4.0, h: 4.0, rotation: 0.0 },
        );
        proj.floors[0].rooms.extend([
            Presence::new(&room_a.id, PresenceRole::Occupied),
            Presence::new(&room_b.id, PresenceRole::Occupied),
        ]);
        proj.footprints.extend([room_a, room_b]);

        let settings = AppSettings {
            snap: true,
            grid: false,
            snap_options: SnapOptions::all(),
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.canvas_size = Some((1200.0, 800.0));
        ed.viewport_mut().pan_x = 80.0;
        ed.viewport_mut().pan_y = 80.0;
        ed.viewport_mut().zoom = 40.0;
        ed.set_tool(Tool::FreeDraw);

        // 1. Place vertex 0 using `MidBetweenTwoPoints` between Room A NE (4,0) and Room B NW (10,0)
        //    -> MUST land at exact midpoint (7.0, 0.0) and auto-clear override!
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
            first_pt: None,
            preview_pt: Vec2::ZERO,
        }));
        let (p1x, p1y) = ed.viewport().w2s(Vec2::new(4.03, 0.02));
        ed.pointer_move(f64::from(p1x), f64::from(p1y), &settings);
        ed.pointer_down(f64::from(p1x), f64::from(p1y), false, false, &settings);
        assert!(ed.free_draw_draft.is_none(), "First M2P click records P1, does not place vertex yet");
        assert!(matches!(
            ed.free_draw_snap_override,
            Some(FreeDrawSnapOverride::MidBetweenTwoPoints { first_pt: Some(_), .. })
        ));

        let (p2x, p2y) = ed.viewport().w2s(Vec2::new(9.98, 0.03));
        ed.pointer_move(f64::from(p2x), f64::from(p2y), &settings);
        ed.pointer_down(f64::from(p2x), f64::from(p2y), false, false, &settings);
        assert!(ed.free_draw_snap_override.is_none(), "Override must auto-clear after vertex placement");
        let pts0 = &ed.free_draw_draft.as_ref().unwrap().pts;
        assert_eq!(pts0.len(), 1);
        assert!(
            pts0[0].dist(Vec2::new(7.0, 0.0)) < 1e-6,
            "M2P vertex must be placed at exact (4+10)/2 = (7,0), got {:?}",
            pts0[0]
        );

        // 2. Place vertex 1 using `Only(Midpoint)` near Room B West midpoint (10.0, 2.0) -> exact (10,2)
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::Only(SnapOptionKind::Midpoint)));
        let (mx, my) = ed.viewport().w2s(Vec2::new(10.04, 2.05));
        ed.pointer_move(f64::from(mx), f64::from(my), &settings);
        ed.pointer_down(f64::from(mx), f64::from(my), false, false, &settings);
        assert!(ed.free_draw_snap_override.is_none());
        let pts1 = &ed.free_draw_draft.as_ref().unwrap().pts;
        assert!(pts1[1].dist(Vec2::new(10.0, 2.0)) < 1e-6);

        // 3. Place vertex 2 using `None` right near Room A SE (4.05, 4.05) -> MUST NOT snap to (4,4)!
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::None));
        let (nx, ny) = ed.viewport().w2s(Vec2::new(4.08, 4.07));
        ed.pointer_move(f64::from(nx), f64::from(ny), &settings);
        ed.pointer_down(f64::from(nx), f64::from(ny), false, false, &settings);
        assert!(ed.free_draw_snap_override.is_none());
        let pts2 = &ed.free_draw_draft.as_ref().unwrap().pts;
        assert!(
            pts2[2].dist(Vec2::new(4.08, 4.07)) < 1e-3 && pts2[2].dist(Vec2::new(4.0, 4.0)) > 0.05,
            "None override must bypass all snaps for this single vertex"
        );

        // 4. Activate M2P then clear override (as Esc does) -> sketch vertices MUST remain intact!
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
            first_pt: None,
            preview_pt: Vec2::ZERO,
        }));
        ed.free_draw_snap_override = None;
        assert_eq!(ed.free_draw_draft.as_ref().unwrap().pts.len(), 3);
    }

    #[test]
    fn poly_and_tri_constrained_vertex_drag_perpendicular_parallel_and_right_angle_snapping() {
        use crate::model::{SnapOptions, VertexLock};
        use crate::snap::SnapKind;

        // Reproduces user's exact screenshot: Room 44 right triangle with angled hypotenuse (~41.6°)
        // and area-locked Room 45 polygon with v0 (top-left) Shift-locked along Custom(42°) and
        // adjacent v4 sliding along Room 44's hypotenuse (Custom(42°)) while area stays exact!
        let mut proj = Project::new_empty("ConstrainedPolyPerpSnap");
        let tri_a = Vec2::new(0.0, 0.0);
        let tri_b = Vec2::new(0.0, 2.83);
        let tri_c = Vec2::new(3.19, 2.83);
        let hyp_dir = Vec2::new(tri_c.x - tri_a.x, tri_c.y - tri_a.y);
        let hyp_len = hyp_dir.x.hypot(hyp_dir.y);
        let hyp_u = Vec2::new(hyp_dir.x / hyp_len, hyp_dir.y / hyp_len);
        let hyp_angle = hyp_u.y.atan2(hyp_u.x);
        let hyp_normal = Vec2::new(hyp_u.y, -hyp_u.x); // points NE (into Room 45)

        let room44 = Footprint::new(
            "Room 44",
            ShapeGeometry::Tri {
                v: [tri_a, tri_b, tri_c],
            },
        );
        // Point on hypotenuse at t = 0.45 and t = 0.90
        let v4 = Vec2::new(tri_a.x + hyp_dir.x * 0.45, tri_a.y + hyp_dir.y * 0.45);
        let v3 = Vec2::new(tri_a.x + hyp_dir.x * 0.90, tri_a.y + hyp_dir.y * 0.90);
        // Place v0 slightly off perpendicular from v4 along hyp_u so dragging v0 along hyp_u sweeps
        // right through exact perpendicularity `(v0 - v4) ⊥ hyp_u`!
        let v0 = Vec2::new(
            v4.x + hyp_normal.x * 1.15 + hyp_u.x * 0.40,
            v4.y + hyp_normal.y * 1.15 + hyp_u.y * 0.40,
        );
        let v1 = Vec2::new(3.8, 1.3);
        let v2 = Vec2::new(6.2, 1.3);
        let v2b = Vec2::new(6.2, 2.83);
        let mut room45 = Footprint::new(
            "Room 45",
            ShapeGeometry::Poly {
                pts: vec![v0, v1, v2, v2b, v3, v4],
            },
        );
        let target_area = room45.geometry.area();
        room45.area_lock = true;
        room45.area_target = Some(target_area);
        let r45_id = room45.id.clone();
        let pr45 = Presence::new(&r45_id, PresenceRole::Occupied);
        let pr45_id = pr45.id.clone();
        proj.floors[0].rooms.extend([
            Presence::new(&room44.id, PresenceRole::Occupied),
            pr45,
        ]);
        proj.footprints.extend([room44, room45]);

        let mut opts = SnapOptions::none();
        opts.perpendicular = true;
        opts.parallel = true;
        let settings = AppSettings {
            snap: true,
            grid: false,
            snap_options: opts,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.canvas_size = Some((1200.0, 800.0));
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 140.0;
        ed.viewport_mut().zoom = 80.0;

        // Lock v1, v2, v2b, v3 Fixed; v0 & v4 AxisCustom(hyp_angle) just like the screenshot!
        ed.set_vertex_lock(&r45_id, 0, VertexLock::AxisCustom { angle_rad: hyp_angle });
        ed.set_vertex_lock(&r45_id, 1, VertexLock::Fixed);
        ed.set_vertex_lock(&r45_id, 2, VertexLock::Fixed);
        ed.set_vertex_lock(&r45_id, 3, VertexLock::Fixed);
        ed.set_vertex_lock(&r45_id, 4, VertexLock::Fixed);
        ed.set_vertex_lock(&r45_id, 5, VertexLock::AxisCustom { angle_rad: hyp_angle });

        ed.select_presence(&pr45_id, false);
        ed.enter_poly_vertex_edit(&r45_id);
        ed.shift_held = true;

        let (sx0, sy0) = ed.viewport().w2s(v0);
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);

        // Sweep v0 along Custom(hyp_angle) near where edge (v0 - v5_post_solve) is perpendicular to Room 44's hypotenuse!
        let mut snapped_perp = false;
        for step in -25..=25 {
            let s = step as f64 * 0.04;
            let cursor_w = Vec2::new(v0.x + hyp_u.x * s, v0.y + hyp_u.y * s);
            let (mx, my) = ed.viewport().w2s(cursor_w);
            ed.pointer_move(f64::from(mx), f64::from(my), &settings);
            if let Some(hit) = ed.active_snaps.first()
                && hit.kind == SnapKind::Perpendicular
                && let Some((ea, eb)) = hit.highlight_edge
            {
                let is_hyp = (ea.dist(tri_a) < 1e-4 && eb.dist(tri_c) < 1e-4)
                    || (ea.dist(tri_c) < 1e-4 && eb.dist(tri_a) < 1e-4);
                if !is_hyp {
                    continue;
                }
                let fp = ed.project.footprint(&r45_id).unwrap();
                assert!(
                    (fp.geometry.area() - target_area).abs() < AREA_EPS,
                    "Locked area must stay exact on perpendicular snap"
                );
                if let ShapeGeometry::Poly { pts } = &fp.geometry {
                    let seg = Vec2::new(pts[0].x - pts[5].x, pts[0].y - pts[5].y);
                    let slen = seg.x.hypot(seg.y);
                    let cos_ang = (seg.x * hyp_u.x + seg.y * hyp_u.y).abs() / slen.max(1e-9);
                    assert!(
                        cos_ang < 1e-3,
                        "Edge v0-v5 must be strictly perpendicular to Room 44 hypotenuse (|cos|={cos_ang})"
                    );
                    snapped_perp = true;
                    break;
                }
            }
        }
        assert!(
            snapped_perp,
            "Dragging Shift-constrained Poly vertex next to angled Triangle must snap Perpendicular to hypotenuse"
        );
        ed.pointer_up();
        ed.shift_held = false;
    }

    #[test]
    fn imported_media_annotation_lifecycle_edge_selection_scale_opacity_order_and_export() {
        use crate::editor::MediaOrderAction;
        use crate::export::{render_pdf, render_png, render_svg, ExportOptions};
        use crate::model::{Annotation, AnnotationKind};
        use base64::Engine;

        // Build a valid tiny 4x4 RGBA PNG in memory
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 4, 4);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            let px = [220u8, 80, 60, 255].repeat(16);
            w.write_image_data(&px).unwrap();
        }
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);

        let mut proj = Project::new_empty("MediaAnnotationE2E");
        let room = Footprint::new(
            "Room 1",
            ShapeGeometry::Rect { x: 2.0, y: 2.0, w: 4.0, h: 3.0, rotation: 0.0 },
        );
        let r_id = room.id.clone();
        proj.floors[0].rooms.push(Presence::new(&r_id, PresenceRole::Occupied));
        proj.footprints.push(room);

        let settings = AppSettings {
            show_annotations: true,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.canvas_size = Some((1000.0, 800.0));
        ed.viewport_mut().pan_x = 100.0;
        ed.viewport_mut().pan_y = 100.0;
        ed.viewport_mut().zoom = 50.0;

        // 1. Viewport-scaled outline placement preview -> Left-click commits Media annotation!
        ed.begin_media_placement("site-plan.pdf (p. 2)".into(), png_b64.clone(), 400, 200);
        assert!(ed.media_place_preview.is_some());
        let (pw, ph) = {
            let p = ed.media_place_preview.as_ref().unwrap();
            (p.w_m, p.h_m)
        };
        assert!((pw / ph - 2.0).abs() < 1e-6, "Media outline must preserve 400:200 aspect ratio");
        let (cx, cy) = ed.viewport().w2s(Vec2::new(5.0, 4.0));
        ed.pointer_move(f64::from(cx), f64::from(cy), &settings);
        let toast = ed.pointer_down(f64::from(cx), f64::from(cy), false, false, &settings);
        assert!(toast.is_some());
        assert!(ed.media_place_preview.is_none());
        let media_id = ed.anchor_annotation_id().expect("Placed media should be selected").to_string();

        // Extract placed rect
        let (mx, my, mw, mh) = match &ed.selected_annotation().unwrap().kind {
            AnnotationKind::Media { x, y, w, h, .. } => (*x, *y, *w, *h),
            _ => panic!("Expected Media annotation"),
        };

        // 2. Edge-ONLY selection: clicking center MUST NOT select media; clicking border DOES!
        assert!(
            ed.hit_test_annotation(Vec2::new(mx + mw * 0.5, my + mh * 0.5), true).is_none(),
            "Media interior must NOT be selectable"
        );
        assert_eq!(
            ed.hit_test_annotation(Vec2::new(mx, my + mh * 0.5), true).as_deref(),
            Some(media_id.as_str()),
            "Media outer edge MUST be selectable"
        );

        // 3. 2-Point real-world Scale calibration (pick two points 1.0m apart -> set to 2.5m => 2.5x scale!)
        ed.begin_media_scale(&media_id);
        let p1 = Vec2::new(mx + 1.0, my + 1.0);
        let p2 = Vec2::new(mx + 2.0, my + 1.0);
        let (s1x, s1y) = ed.viewport().w2s(p1);
        let (s2x, s2y) = ed.viewport().w2s(p2);
        ed.pointer_down(f64::from(s1x), f64::from(s1y), false, false, &settings);
        ed.pointer_down(f64::from(s2x), f64::from(s2y), false, false, &settings);
        assert!(ed.media_scale_draft.as_ref().is_some_and(|d| d.p1.is_some() && d.p2.is_some()));
        ed.apply_media_scale_distance(2.5).unwrap();
        assert!(ed.media_scale_draft.is_none());
        if let AnnotationKind::Media { w, h, .. } = &ed.selected_annotation().unwrap().kind {
            assert!((*w - mw * 2.5).abs() < 1e-6);
            assert!((*h - mh * 2.5).abs() < 1e-6);
        }

        // 4. Transparency & Render Order (stepping across the room layer!)
        ed.set_media_opacity(&media_id, 0.40);
        let note = Annotation::new(
            "#DC2626",
            2.0,
            AnnotationKind::Text {
                pos: Vec2::new(1.0, 1.0),
                content: "Front Note".into(),
                font_size: 14.0,
                bold: false,
                has_leader: false,
                leader_tip: None,
                leader_attach: None,
                leader_arrow: crate::model::ArrowEnd::None,
                leader_gap: 6.0,
                leader_text_attach: crate::model::LeaderTextAttachment::Middle,
            },
        );
        ed.project.floors[0].annotations.push(note);

        // Starts above rooms -> MoveBack steps behind rooms -> MoveFront steps above rooms ->
        // Top moves to end above Front Note -> Bottom moves behind rooms at index 0!
        assert!(!ed.selected_annotation().unwrap().is_background_media());
        ed.reorder_media(&media_id, MediaOrderAction::MoveBack);
        assert!(ed.selected_annotation().unwrap().is_background_media());
        ed.reorder_media(&media_id, MediaOrderAction::MoveFront);
        assert!(!ed.selected_annotation().unwrap().is_background_media());
        ed.reorder_media(&media_id, MediaOrderAction::Top);
        assert_eq!(ed.project.floors[0].annotations.last().unwrap().id, media_id);
        ed.reorder_media(&media_id, MediaOrderAction::Bottom);
        assert!(ed.selected_annotation().unwrap().is_background_media());
        assert_eq!(ed.project.floors[0].annotations.first().unwrap().id, media_id);

        // 5. Export round-trip: SVG, PNG, and PDF all render cleanly with embedded Media!
        let opts = ExportOptions {
            include_annotations: true,
            ..ExportOptions::default()
        };
        let fl_id = ed.active_floor_id.clone();
        let svg = render_svg(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(svg.contains("data:image/png;base64,"), "SVG must embed imported media");
        let png_out = render_png(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(png_out.starts_with(b"\x89PNG"));
        let pdf_out = render_pdf(&ed.project, &fl_id, &settings, &opts).unwrap();
        assert!(pdf_out.starts_with(b"%PDF-1.4"));
        let pdf_str = String::from_utf8_lossy(&pdf_out);
        assert!(pdf_str.contains("/Subtype /Image"), "PDF must emit Image XObject for imported media");
    }

    #[test]
    fn ctrl_drag_duplicates_rooms_and_annotations_while_ctrl_click_preserves_multiselect() {
        use crate::model::{Annotation, AnnotationKind, WallRef};

        let mut proj = Project::new_empty("CtrlDragDuplicateTest");
        let r1 = Footprint::new(
            "Room A",
            ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 3.0, h: 3.0, rotation: 0.0 },
        );
        let r2 = Footprint::new(
            "Room B",
            ShapeGeometry::Rect { x: 3.0, y: 0.0, w: 3.0, h: 3.0, rotation: 0.0 },
        );
        let id1 = r1.id.clone();
        let id2 = r2.id.clone();
        let pr1 = Presence::new(&id1, PresenceRole::Occupied);
        let pr2 = Presence::new(&id2, PresenceRole::Occupied);
        let pr1_id = pr1.id.clone();
        let pr2_id = pr2.id.clone();
        proj.floors[0].rooms.extend([pr1, pr2]);
        proj.footprints.extend([r1, r2]);
        let note = Annotation::new(
            "#111827",
            2.0,
            AnnotationKind::Text {
                pos: Vec2::new(1.0, 6.0),
                content: "Stamp".into(),
                font_size: 14.0,
                bold: false,
                has_leader: false,
                leader_tip: None,
                leader_attach: None,
                leader_arrow: crate::model::ArrowEnd::None,
                leader_gap: 6.0,
                leader_text_attach: crate::model::LeaderTextAttachment::Middle,
            },
        );
        let note_id = note.id.clone();
        proj.floors[0].annotations.push(note);

        let settings = AppSettings {
            snap: false,
            grid: false,
            show_annotations: true,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 80.0;
        ed.viewport_mut().pan_y = 80.0;
        ed.viewport_mut().zoom = 40.0;
        ed.glue_walls(
            WallRef { fp_id: id1.clone(), edge_index: 1 },
            WallRef { fp_id: id2.clone(), edge_index: 3 },
        )
        .unwrap();

        // 1. Ctrl + Click (no drag) on Room A then Room B -> multi-selects BOTH without duplicating!
        let (a1x, a1y) = ed.viewport().w2s(Vec2::new(1.5, 1.5));
        ed.pointer_down(f64::from(a1x), f64::from(a1y), false, false, &settings);
        ed.pointer_up();
        let (b1x, b1y) = ed.viewport().w2s(Vec2::new(4.5, 1.5));
        ed.pointer_down(f64::from(b1x), f64::from(b1y), true, false, &settings);
        ed.pointer_up();
        assert_eq!(ed.selection.len(), 2, "Ctrl+Click without drag must add Room B to multi-selection");
        assert_eq!(ed.project.footprints.len(), 2, "Ctrl+Click must NOT duplicate");

        // 2. Ctrl + Drag Room A+B down by +5m -> duplicates BOTH rooms + internal glue, originals stay put!
        let (dx, dy) = ed.viewport().w2s(Vec2::new(1.5, 6.5));
        ed.pointer_down(f64::from(a1x), f64::from(a1y), true, false, &settings);
        ed.pointer_move(f64::from(dx), f64::from(dy), &settings);
        ed.pointer_up();
        assert_eq!(ed.project.footprints.len(), 4, "Ctrl+Drag must create 2 fresh duplicates");
        assert_eq!(ed.project.glues.len(), 2, "Ctrl+Drag must preserve internal wall glue on duplicates");
        // Originals remain untouched at y = 0.0
        assert!((ed.project.footprint(&id1).unwrap().geometry.bbox().y - 0.0).abs() < 1e-6);
        assert!((ed.project.footprint(&id2).unwrap().geometry.bbox().y - 0.0).abs() < 1e-6);
        // Undo removes both duplicates in 1 atomic step!
        ed.undo();
        assert_eq!(ed.project.footprints.len(), 2);
        assert_eq!(ed.project.glues.len(), 1);
        assert!(ed.project.footprint(&id1).is_some() && ed.project.footprint(&id2).is_some());
        let _ = (&pr1_id, &pr2_id);

        // 3. Ctrl + Drag annotation -> clones annotation while leaving original untouched!
        let (nx0, ny0) = ed.viewport().w2s(Vec2::new(1.0, 6.0));
        let (nx1, ny1) = ed.viewport().w2s(Vec2::new(5.0, 6.0));
        ed.pointer_down(f64::from(nx0), f64::from(ny0), true, false, &settings);
        ed.pointer_move(f64::from(nx1), f64::from(ny1), &settings);
        ed.pointer_up();
        assert_eq!(ed.project.floors[0].annotations.len(), 2);
        let orig_note = ed.project.floors[0].annotations.iter().find(|a| a.id == note_id).unwrap();
        if let AnnotationKind::Text { pos, .. } = orig_note.kind {
            assert!(pos.dist(Vec2::new(1.0, 6.0)) < 1e-6, "Original annotation must not move");
        }
    }

    #[test]
    fn edge_cases_1_3_4_5_6_7_9_10_14_16_17_19_20_comprehensive_e2e() {
        use crate::geometry::{
            signed_polygon_area, solve_polygon_area_lock, walls_collinearity_error, NoSnap,
            SnapProvider, MIN_POLY_AREA,
        };
        use crate::model::{
            Annotation, AnnotationKind, ArrowEnd, LeaderAnchorMode, LeaderAttachment,
            LeaderTextAttachment, SnapOptions, VertexLock, WallGlue, WallRef,
        };
        use crate::snap::{SnapContext, SnapKind};

        // --- Edge Case 1: delete_room_everywhere prunes dangling glues ---
        {
            let mut p = Project::new_empty("EC1");
            let a = Footprint::new("A", ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 3.0, h: 3.0, rotation: 0.0 });
            let b = Footprint::new("B", ShapeGeometry::Rect { x: 3.0, y: 0.0, w: 3.0, h: 3.0, rotation: 0.0 });
            let (aid, bid) = (a.id.clone(), b.id.clone());
            p.floors[0].rooms.extend([
                Presence::new(&aid, PresenceRole::Occupied),
                Presence::new(&bid, PresenceRole::Occupied),
            ]);
            p.footprints.extend([a, b]);
            let mut ed = EditorState::open(p);
            ed.glue_walls(WallRef { fp_id: aid.clone(), edge_index: 1 }, WallRef { fp_id: bid, edge_index: 3 }).unwrap();
            assert_eq!(ed.project.glues.len(), 1);
            ed.delete_room_everywhere(&aid);
            assert!(ed.project.glues.is_empty(), "EC1: glues referencing deleted footprint must be pruned");
        }

        // --- Edge Case 3: committed_project() never leaks live Move or 3-click Rotate previews ---
        {
            let mut p = Project::new_empty("EC3");
            let r = Footprint::new("R", ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 4.0, h: 3.0, rotation: 0.0 });
            let rid = r.id.clone();
            let pr = Presence::new(&rid, PresenceRole::Occupied);
            let prid = pr.id.clone();
            p.floors[0].rooms.push(pr);
            p.footprints.push(r);
            let settings = AppSettings { snap: false, grid: false, ..AppSettings::default() };
            let mut ed = EditorState::open(p);
            ed.viewport_mut().zoom = 40.0;
            ed.select_presence(&prid, false);
            ed.set_tool(Tool::Rotate);
            let (p1x, p1y) = ed.viewport().w2s(Vec2::new(0.0, 0.0));
            let (p2x, p2y) = ed.viewport().w2s(Vec2::new(4.0, 0.0));
            let (p3x, p3y) = ed.viewport().w2s(Vec2::new(0.0, 4.0));
            ed.pointer_down(f64::from(p1x), f64::from(p1y), false, false, &settings);
            ed.pointer_up();
            ed.pointer_down(f64::from(p2x), f64::from(p2y), false, false, &settings);
            ed.pointer_up();
            ed.pointer_move(f64::from(p3x), f64::from(p3y), &settings);
            assert!(ed.is_mutating_drag(), "EC3: active Rotate preview must count as mutating drag");
            assert!(
                ed.committed_project().footprint(&rid).unwrap().geometry.rotation().abs() < 1e-9,
                "EC3: committed_project() must stay at 0° during live 3-click rotation preview"
            );
            assert!(ed.project.footprint(&rid).unwrap().geometry.rotation().abs() > 0.5);
            ed.cancel_rotate_tool();
        }

        // --- Edge Case 4: LeaderAttachment remapping on Poly vertex insert/remove + no modulo wrap ---
        {
            let mut p = Project::new_empty("EC4");
            let poly = Footprint::new(
                "Poly",
                ShapeGeometry::Poly {
                    pts: vec![
                        Vec2::new(0.0, 0.0),
                        Vec2::new(4.0, 0.0),
                        Vec2::new(4.0, 4.0),
                        Vec2::new(0.0, 4.0),
                    ],
                },
            );
            let pid = poly.id.clone();
            p.floors[0].rooms.push(Presence::new(&pid, PresenceRole::Occupied));
            p.footprints.push(poly);
            let att = LeaderAttachment {
                fp_id: pid.clone(),
                mode: LeaderAnchorMode::Vertex { index: 2 }, // (4,4)
            };
            p.floors[0].annotations.push(Annotation::new(
                "#111",
                2.0,
                AnnotationKind::Text {
                    pos: Vec2::new(6.0, 6.0),
                    content: "Corner".into(),
                    font_size: 12.0,
                    bold: false,
                    has_leader: true,
                    leader_tip: Some(Vec2::new(4.0, 4.0)),
                    leader_attach: Some(att),
                    leader_arrow: ArrowEnd::FilledArrow,
                    leader_gap: 6.0,
                    leader_text_attach: LeaderTextAttachment::Middle,
                },
            ));
            let mut ed = EditorState::open(p);
            // Insert vertex after index 0 -> vertex 2 shifts to index 3!
            ed.insert_poly_vertex(&pid, 0, Vec2::new(2.0, -0.5)).unwrap();
            let tip = ed.project.floors[0].annotations[0]
                .resolved_leader_tip(&ed.project, &ed.active_floor_id)
                .unwrap();
            assert!(tip.dist(Vec2::new(4.0, 4.0)) < 1e-6, "EC4: leader must track (4,4) after insert");
            // Out-of-bounds index MUST resolve to None (never modulo wrap!)
            let oob = LeaderAttachment {
                fp_id: pid.clone(),
                mode: LeaderAnchorMode::Vertex { index: 99 },
            };
            assert!(oob.resolve(&ed.project, &ed.active_floor_id).is_none());
        }

        // --- Edge Case 5: Cross-floor glue rejected & floor switch clears pending_glue_wall ---
        {
            let mut p = Project::new_empty("EC5");
            let r1 = Footprint::new("G1", ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 4.0, h: 4.0, rotation: 0.0 });
            let r2 = Footprint::new("U1", ShapeGeometry::Rect { x: 4.0, y: 0.0, w: 4.0, h: 4.0, rotation: 0.0 });
            let (id1, id2) = (r1.id.clone(), r2.id.clone());
            p.floors[0].rooms.push(Presence::new(&id1, PresenceRole::Occupied));
            p.footprints.extend([r1, r2]);
            let mut ed = EditorState::open(p);
            ed.add_floor();
            let f1 = ed.active_floor_id.clone();
            ed.project.floor_mut(&f1).unwrap().rooms.push(Presence::new(&id2, PresenceRole::Occupied));
            ed.pending_glue_wall = Some(WallRef { fp_id: id2.clone(), edge_index: 3 });
            assert!(
                ed.glue_walls(WallRef { fp_id: id1, edge_index: 1 }, WallRef { fp_id: id2, edge_index: 3 }).is_err(),
                "EC5: rooms on different floors must not glue"
            );
            let f0 = ed.project.floors[0].id.clone();
            ed.switch_floor(&f0);
            assert!(ed.pending_glue_wall.is_none(), "EC5: switch_floor must clear pending_glue_wall");
        }

        // --- Edge Case 6: Stage 3 general quadratic 2-vertex area solver ---
        {
            // Non-convex pentagon where two adjacent unlocked vertices share a strong quadratic c_ij term
            let pts = vec![
                Vec2::new(0.0, 0.0),
                Vec2::new(4.0, 0.0),
                Vec2::new(4.0, 3.0),
                Vec2::new(2.0, 1.8),
                Vec2::new(0.0, 3.0),
            ];
            let locks = vec![
                VertexLock::Fixed,
                VertexLock::Fixed,
                VertexLock::AxisX,
                VertexLock::AxisY,
                VertexLock::Fixed,
            ];
            let res = solve_polygon_area_lock(&pts, &pts, &[false; 5], &locks, 15.5, MIN_POLY_AREA);
            assert!(
                res.exact,
                "EC6: Stage 3 quadratic solver must reach target area 15.5 m², err={:?}",
                res.failure_reason
            );
            let area = signed_polygon_area(&res.pts).abs();
            assert!((area - 15.5).abs() < AREA_EPS, "EC6: expected 15.5 m², got {area}");
        }

        // --- Edge Case 7 & 9: Shift lock conflict message & exact iso-area intersection ---
        {
            // Triangle with Fixed base (0,0)-(4,0) and top vertex (2,3) locked AxisX (strictly parallel
            // to chord, so g_i · u == 0!). With drifted target area 8.0 != 6.0, Shift-locked AxisX
            // cannot reach target area -> emits clear Shift conflict message (NOT false collinearity)!
            let tri_geom = ShapeGeometry::Tri {
                v: [Vec2::new(0.0, 0.0), Vec2::new(4.0, 0.0), Vec2::new(2.0, 3.0)],
            };
            let locks_x = vec![VertexLock::Fixed, VertexLock::Fixed, VertexLock::AxisX];
            let mut no_snap = NoSnap;
            let res_conflict = ShapeGeometry::drag_handle_with_constraints(
                &tri_geom,
                HandleId::Vertex(2),
                Vec2::new(5.0, 3.0),
                Vec2::new(2.0, 3.0),
                true,
                8.0,
                &mut no_snap,
                &locks_x,
                0,
                true,
            );
            let err = res_conflict
                .reject_reason
                .expect("EC9: Shift axis parallel to iso-area line with nonzero area deficit must reject clearly");
            assert!(
                err.contains("Shift lock axis conflicts"),
                "EC9: expected clear Shift conflict message, got: {err}"
            );
            // Meanwhile, with AxisY (g_i · u != 0) and area = 6.0, dragging pins cleanly at (2, 3) with exact 6.0 m²!
            let locks_y = vec![VertexLock::Fixed, VertexLock::Fixed, VertexLock::AxisY];
            let res_ok = ShapeGeometry::drag_handle_with_constraints(
                &tri_geom,
                HandleId::Vertex(2),
                Vec2::new(2.0, 4.5),
                Vec2::new(2.0, 3.0),
                true,
                6.0,
                &mut no_snap,
                &locks_y,
                0,
                true,
            );
            assert!(!res_ok.rejected && (res_ok.geometry.area() - 6.0).abs() < AREA_EPS);
        }

        // --- Edge Case 10: Far-from-origin UTM coordinates maintain full f64 area precision ---
        {
            let ox = 500_000.0;
            let oy = 4_800_000.0;
            let pts = vec![
                Vec2::new(ox, oy),
                Vec2::new(ox + 5.0, oy),
                Vec2::new(ox + 5.0, oy + 4.0),
                Vec2::new(ox, oy + 4.0),
            ];
            let a = signed_polygon_area(&pts).abs();
            assert!((a - 20.0).abs() < 1e-9, "EC10: UTM polygon area lost precision: {a}");
        }

        // --- Edge Case 14: 1 mm coincidence threshold in snap_along_axis ---
        {
            let mut p = Project::new_empty("EC14");
            let guide = Footprint::new(
                "Guide",
                ShapeGeometry::Rect { x: 4.0, y: 0.004, w: 3.0, h: 3.0, rotation: 0.0 },
            );
            p.floors[0].rooms.push(Presence::new(&guide.id, PresenceRole::Occupied));
            p.footprints.push(guide);
            let fl = p.floors[0].id.clone();
            let mut ctx = SnapContext::build_full(
                &p,
                &fl,
                &[],
                true,
                false,
                0.5,
                40.0,
                true,
                None,
                SnapOptions::all(),
            );
            // Slide strictly along y = 0.0 toward x = 4.0; Guide's corner is 4 mm off-line at (4.0, 0.004)
            let snapped_dist = ctx.snap_along_axis(
                Vec2::new(0.0, 0.0),
                Vec2::new(1.0, 0.0),
                4.02,
                0.0,
                -100.0,
                100.0,
            );
            assert!((snapped_dist - 4.0).abs() < 1e-6);
            let hit = ctx.take_hits().into_iter().next().unwrap();
            assert_ne!(
                hit.kind,
                SnapKind::Vertex,
                "EC14: vertex 4 mm off constrained line must emit Align guide, NOT false Vertex contact"
            );
        }

        // --- Edge Case 16 & 17: Zero-overlap glued seam hidden & 1° 20m walls rejected ---
        {
            let mut p = Project::new_empty("EC16_17");
            let a = Footprint::new("LongA", ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 20.0, h: 2.0, rotation: 0.0 });
            let b = Footprint::new(
                "AngledB",
                ShapeGeometry::Rect { x: 0.0, y: 2.0, w: 20.0, h: 2.0, rotation: 1.0_f64.to_radians() },
            );
            let c = Footprint::new("FarC", ShapeGeometry::Rect { x: 30.0, y: 0.0, w: 4.0, h: 2.0, rotation: 0.0 });
            let (aid, bid, cid) = (a.id.clone(), b.id.clone(), c.id.clone());
            p.floors[0].rooms.extend([
                Presence::new(&aid, PresenceRole::Occupied),
                Presence::new(&bid, PresenceRole::Occupied),
                Presence::new(&cid, PresenceRole::Occupied),
            ]);
            p.footprints.extend([a, b, c]);
            let mut ed = EditorState::open(p);
            assert!(
                ed.glue_walls(WallRef { fp_id: aid.clone(), edge_index: 2 }, WallRef { fp_id: bid, edge_index: 0 }).is_err(),
                "EC17: 20 m walls angled 1° apart must NOT glue"
            );
            // Manually inject zero-overlap collinear glue between LongA top (x=0..20, y=0) & FarC top (x=30..34, y=0)
            ed.project.glues.push(WallGlue::new(
                WallRef { fp_id: aid, edge_index: 0 },
                WallRef { fp_id: cid, edge_index: 0 },
            ));
            let seams = ed.active_floor_glue_seams();
            assert_eq!(
                seams.len(),
                1,
                "Separated collinear glued walls must emit a dashed vertex-to-vertex connector"
            );
            assert!(seams[0].separated);
            assert!(seams[0].seg_a.dist(Vec2::new(20.0, 0.0)) < 1e-6);
            assert!(seams[0].seg_b.dist(Vec2::new(30.0, 0.0)) < 1e-6);
        }

        // --- Edge Case 19: Duplicate preserves Opening role + deleting_floor_orphans_openings ---
        {
            let mut p = Project::new_empty("EC19");
            let shaft = Footprint::new("Atrium", ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 4.0, h: 4.0, rotation: 0.0 });
            let sid = shaft.id.clone();
            p.floors[0].rooms.push(Presence::new(&sid, PresenceRole::Occupied));
            p.footprints.push(shaft);
            let mut ed = EditorState::open(p);
            ed.add_floor();
            let f0 = ed.project.floors[0].id.clone();
            let f1 = ed.project.floors[1].id.clone();
            let pr_open = Presence::new(&sid, PresenceRole::OpenToBelow);
            let pr_open_id = pr_open.id.clone();
            ed.project.floor_mut(&f1).unwrap().rooms.push(pr_open);
            // Deleting Ground floor would orphan Atrium's opening on Floor 2!
            assert_eq!(ed.deleting_floor_orphans_openings(&f0), vec!["Atrium".to_string()]);
            // Duplicating an Opening preserves PresenceRole::OpenToBelow!
            ed.select_presence(&pr_open_id, false);
            ed.duplicate_selection();
            let f1_rooms = &ed.project.floor(&f1).unwrap().rooms;
            assert_eq!(f1_rooms.len(), 2);
            assert_eq!(f1_rooms[1].role, PresenceRole::OpenToBelow, "EC19: duplicate must preserve OpenToBelow role");
        }

        // --- Edge Case 20: 2x2 locked glued rectangle loop (move/rotate rigid + edge drag blocked) ---
        {
            let mut p = Project::new_empty("EC20");
            let mk = |name: &str, x: f64, y: f64| {
                let mut f = Footprint::new(name, ShapeGeometry::Rect { x, y, w: 4.0, h: 3.0, rotation: 0.0 });
                f.area_lock = true;
                f.area_target = Some(12.0);
                f
            };
            let tl = mk("TL", 0.0, 0.0);
            let tr = mk("TR", 4.0, 0.0);
            let bl = mk("BL", 0.0, 3.0);
            let br = mk("BR", 4.0, 3.0);
            let (id_tl, id_tr, id_bl, id_br) = (tl.id.clone(), tr.id.clone(), bl.id.clone(), br.id.clone());
            let pr_tl = Presence::new(&id_tl, PresenceRole::Occupied);
            let pr_tl_id = pr_tl.id.clone();
            p.floors[0].rooms.extend([
                pr_tl,
                Presence::new(&id_tr, PresenceRole::Occupied),
                Presence::new(&id_bl, PresenceRole::Occupied),
                Presence::new(&id_br, PresenceRole::Occupied),
            ]);
            p.footprints.extend([tl, tr, bl, br]);
            let settings = AppSettings { snap: false, grid: false, ..AppSettings::default() };
            let mut ed = EditorState::open(p);
            ed.viewport_mut().zoom = 40.0;
            // Glue full 2x2 loop: TL-E<->TR-W, TR-S<->BR-N, BL-E<->BR-W, TL-S<->BL-N
            ed.glue_walls(WallRef { fp_id: id_tl.clone(), edge_index: 1 }, WallRef { fp_id: id_tr.clone(), edge_index: 3 }).unwrap();
            ed.glue_walls(WallRef { fp_id: id_tr.clone(), edge_index: 2 }, WallRef { fp_id: id_br.clone(), edge_index: 0 }).unwrap();
            ed.glue_walls(WallRef { fp_id: id_bl.clone(), edge_index: 1 }, WallRef { fp_id: id_br.clone(), edge_index: 3 }).unwrap();
            ed.glue_walls(WallRef { fp_id: id_tl.clone(), edge_index: 2 }, WallRef { fp_id: id_bl.clone(), edge_index: 0 }).unwrap();

            // Rigid move of TL moves entire 2x2 glued cluster preserving every glue collinearity!
            let (m0x, m0y) = ed.viewport().w2s(Vec2::new(2.0, 1.5));
            let (m1x, m1y) = ed.viewport().w2s(Vec2::new(5.0, 3.5));
            ed.select_presence(&pr_tl_id, false);
            ed.pointer_down(f64::from(m0x), f64::from(m0y), false, false, &settings);
            ed.pointer_move(f64::from(m1x), f64::from(m1y), &settings);
            ed.pointer_up();
            assert!((ed.project.footprint(&id_br).unwrap().geometry.bbox().x - 7.0).abs() < 1e-6);
            for g in &ed.project.glues {
                let ea = ed.project.footprint(&g.a.fp_id).unwrap().geometry.wall_edge(g.a.edge_index).unwrap();
                let eb = ed.project.footprint(&g.b.fp_id).unwrap().geometry.wall_edge(g.b.edge_index).unwrap();
                let (c, d) = walls_collinearity_error(ea.0, ea.1, eb.0, eb.1).unwrap();
                assert!(c < 1e-6 && d < 1e-6, "EC20: 2x2 loop glue must stay exact after rigid move");
            }
            ed.undo();
            assert!((ed.project.footprint(&id_br).unwrap().geometry.bbox().x - 4.0).abs() < 1e-6);
        }
    }

    #[test]
    fn mixed_room_and_annotation_ctrl_click_multiselect_move_duplicate_nudge_copypaste_delete() {
        use crate::editor::ClipboardContent;
        use crate::model::{Annotation, AnnotationKind, ArrowEnd, LeaderTextAttachment};

        let mut proj = Project::new_empty("MixedMultiselectE2E");
        let r1 = Footprint::new(
            "Room A",
            ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 3.0, h: 3.0, rotation: 0.0 },
        );
        let r2 = Footprint::new(
            "Room B",
            ShapeGeometry::Rect { x: 5.0, y: 0.0, w: 3.0, h: 3.0, rotation: 0.0 },
        );
        let (id1, id2) = (r1.id.clone(), r2.id.clone());
        let pr1 = Presence::new(&id1, PresenceRole::Occupied);
        let pr2 = Presence::new(&id2, PresenceRole::Occupied);
        let (pr1_id, pr2_id) = (pr1.id.clone(), pr2.id.clone());
        proj.floors[0].rooms.extend([pr1, pr2]);
        proj.footprints.extend([r1, r2]);

        let note = Annotation::new(
            "#111827",
            2.0,
            AnnotationKind::Text {
                pos: Vec2::new(1.5, 5.0),
                content: "Note".into(),
                font_size: 14.0,
                bold: false,
                has_leader: false,
                leader_tip: None,
                leader_attach: None,
                leader_arrow: ArrowEnd::None,
                leader_gap: 6.0,
                leader_text_attach: LeaderTextAttachment::Middle,
            },
        );
        let note_id = note.id.clone();
        proj.floors[0].annotations.push(note);

        let settings = AppSettings {
            snap: false,
            grid: false,
            show_annotations: true,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 80.0;
        ed.viewport_mut().pan_y = 80.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Select Room A -> Ctrl+Click Note -> mixed selection!
        let (ra_x, ra_y) = ed.viewport().w2s(Vec2::new(1.5, 1.5));
        ed.pointer_down(f64::from(ra_x), f64::from(ra_y), false, false, &settings);
        ed.pointer_up();
        assert_eq!(ed.selection, vec![pr1_id.clone()]);
        assert!(ed.selected_annotations.is_empty());

        let (nt_x, nt_y) = ed.viewport().w2s(Vec2::new(1.5, 5.0));
        ed.pointer_down(f64::from(nt_x), f64::from(nt_y), true, false, &settings);
        ed.pointer_up();
        assert!(ed.is_mixed_selection(), "Ctrl+Click on annotation must keep Room A selected");
        assert_eq!(ed.selection, vec![pr1_id.clone()]);
        assert_eq!(ed.selected_annotations, vec![note_id.clone()]);
        assert!(ed.active_handles().is_empty() && ed.active_annot_handles().is_empty());

        // Ctrl+Click Room B -> 2 rooms + 1 annotation selected!
        let (rb_x, rb_y) = ed.viewport().w2s(Vec2::new(6.5, 1.5));
        ed.pointer_down(f64::from(rb_x), f64::from(rb_y), true, false, &settings);
        ed.pointer_up();
        assert_eq!(ed.selection, vec![pr1_id.clone(), pr2_id.clone()]);
        assert_eq!(ed.selected_annotations, vec![note_id.clone()]);

        // 2. Dragging Room A moves ALL selected rooms AND the co-selected annotation by (+2, +1)!
        let (mv_x, mv_y) = ed.viewport().w2s(Vec2::new(3.5, 2.5));
        ed.pointer_down(f64::from(ra_x), f64::from(ra_y), false, false, &settings);
        ed.pointer_move(f64::from(mv_x), f64::from(mv_y), &settings);
        ed.pointer_up();
        assert!((ed.project.footprint(&id1).unwrap().geometry.bbox().x - 2.0).abs() < 1e-6);
        assert!((ed.project.footprint(&id2).unwrap().geometry.bbox().x - 7.0).abs() < 1e-6);
        if let AnnotationKind::Text { pos, .. } = ed.project.floors[0].annotations[0].kind {
            assert!(pos.dist(Vec2::new(3.5, 6.0)) < 1e-6, "Annotation must move with mixed selection");
        }

        // 3. Arrow-key nudge moves BOTH rooms & annotation together!
        ed.nudge_selection(1.0, 0.0);
        assert!((ed.project.footprint(&id1).unwrap().geometry.bbox().x - 3.0).abs() < 1e-6);
        if let AnnotationKind::Text { pos, .. } = ed.project.floors[0].annotations[0].kind {
            assert!(pos.dist(Vec2::new(4.5, 6.0)) < 1e-6);
        }

        // 4. Ctrl+Drag duplicates ALL selected rooms AND annotations together!
        let (d0x, d0y) = ed.viewport().w2s(Vec2::new(4.5, 2.5));
        let (d1x, d1y) = ed.viewport().w2s(Vec2::new(4.5, 10.5));
        ed.pointer_down(f64::from(d0x), f64::from(d0y), true, false, &settings);
        ed.pointer_move(f64::from(d1x), f64::from(d1y), &settings);
        let dup_toast = ed.pointer_up();
        assert!(dup_toast.is_some());
        assert_eq!(ed.project.footprints.len(), 4);
        assert_eq!(ed.project.floors[0].annotations.len(), 2);
        ed.undo();
        assert_eq!(ed.project.footprints.len(), 2);
        assert_eq!(ed.project.floors[0].annotations.len(), 1);

        // 5. Copy & Paste mixed selection via ClipboardContent::Mixed!
        ed.selection = vec![pr1_id.clone()];
        ed.selected_annotations = vec![note_id.clone()];
        ed.copy_selection();
        assert!(matches!(ed.clipboard, Some(ClipboardContent::Mixed { .. })));
        ed.begin_paste(&settings);
        ed.update_paste_preview(Vec2::new(15.0, 10.0), &settings);
        assert!(ed.commit_paste().is_some());
        assert_eq!(ed.project.footprints.len(), 3);
        assert_eq!(ed.project.floors[0].annotations.len(), 2);

        // 6. Delete mixed selection removes BOTH rooms and annotations in ONE atomic step!
        ed.delete_selected();
        assert_eq!(ed.project.footprints.len(), 2);
        assert_eq!(ed.project.floors[0].annotations.len(), 1);
        ed.undo();
        assert_eq!(ed.project.footprints.len(), 3);
        assert_eq!(ed.project.floors[0].annotations.len(), 2);
    }

    #[test]
    fn edge_case_18_option_b_cross_floor_intersection_auto_locks() {
        use crate::model::{edge_case_showcase_projects, VertexLock};

        let ec18 = edge_case_showcase_projects().into_iter().nth(3).unwrap();
        let mut ed = EditorState::open(ec18);
        let atrium_id = ed
            .project
            .footprints
            .iter()
            .find(|f| f.label == "Shared Atrium (Poly)")
            .unwrap()
            .id
            .clone();
        let f1_id = ed.project.floors[0].id.clone();
        let f2_id = ed.project.floors[1].id.clone();

        // Option B: Corner P (4,2) touches Horizontal wall on F1 AND Vertical wall on F2 ->
        // Cross-Floor Intersection infers Fixed on BOTH Floor 1 and Floor 2!
        ed.switch_floor(&f1_id);
        ed.refresh_active_floor_auto_vertex_locks();
        assert_eq!(
            ed.project.footprint(&atrium_id).unwrap().vertex_lock(0),
            VertexLock::Fixed,
            "EC18 Option B: Floor 1 refresh must intersect Floor 2 vertical wall -> Fixed"
        );
        ed.switch_floor(&f2_id);
        ed.refresh_active_floor_auto_vertex_locks();
        assert_eq!(
            ed.project.footprint(&atrium_id).unwrap().vertex_lock(0),
            VertexLock::Fixed,
            "EC18 Option B: Floor 2 refresh must intersect Floor 1 horizontal wall -> Fixed"
        );

        // Delete Floor 2's Upper Wing -> Corner P now only touches Floor 1's horizontal wall ->
        // relaxes automatically to AxisX across both floors!
        let f2_wing_pr = ed
            .project
            .floor(&f2_id)
            .unwrap()
            .rooms
            .iter()
            .find(|r| r.fp_id != atrium_id)
            .unwrap()
            .id
            .clone();
        ed.select_presence(&f2_wing_pr, false);
        ed.delete_selected();
        assert_eq!(
            ed.project.footprint(&atrium_id).unwrap().vertex_lock(0),
            VertexLock::AxisX,
            "EC18 Option B: removing Floor 2 neighbor relaxes Corner P to Floor 1's AxisX"
        );

        // Undo restores Upper Wing -> Corner P returns to Fixed!
        ed.undo();
        assert_eq!(
            ed.project.footprint(&atrium_id).unwrap().vertex_lock(0),
            VertexLock::Fixed
        );
    }

    #[test]
    fn click_to_form_all_room_shapes_rect_circle_tri_l_and_esc_cancel() {
        let proj = Project::new_empty("ClickToFormRoomsTest");
        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 80.0;
        ed.viewport_mut().pan_y = 80.0;
        ed.viewport_mut().zoom = 40.0;

        for (idx, tool) in [Tool::Rect, Tool::Circle, Tool::Tri, Tool::L]
            .into_iter()
            .enumerate()
        {
            ed.set_tool(tool);
            let p1 = Vec2::new(idx as f64 * 6.0, 0.0);
            let p2 = Vec2::new(idx as f64 * 6.0 + 4.0, 3.0);
            let (x1, y1) = ed.viewport().w2s(p1);
            let (x2, y2) = ed.viewport().w2s(p2);

            // Click 1 + mouse release MUST keep Draw active (not finish on release!)
            ed.pointer_down(f64::from(x1), f64::from(y1), false, false, &settings);
            ed.pointer_up();
            assert!(
                ed.is_dragging(),
                "{tool:?}: releasing after Click 1 must keep Draw preview active"
            );
            assert_eq!(ed.project.footprints.len(), idx);

            // Move cursor freely without holding button -> live preview updates!
            ed.pointer_move(f64::from(x2), f64::from(y2), &settings);
            assert!(ed.is_dragging());

            // Click 2 commits the room and returns to Select!
            let toast = ed.pointer_down(f64::from(x2), f64::from(y2), false, false, &settings);
            ed.pointer_up();
            assert!(toast.is_some());
            assert!(!ed.is_dragging());
            assert_eq!(ed.tool, Tool::Select);
            assert_eq!(ed.project.footprints.len(), idx + 1);
        }

        // Verify Esc (`cancel_gesture`) cancels cleanly after Click 1 without creating a room!
        ed.set_tool(Tool::Rect);
        let (sx, sy) = ed.viewport().w2s(Vec2::new(0.0, 10.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_up();
        assert!(ed.is_dragging());
        assert!(ed.cancel_gesture());
        assert!(!ed.is_dragging());
        assert_eq!(ed.project.footprints.len(), 4);
    }

    #[test]
    fn click_to_move_vertices_alongside_drag_to_move_on_freedraw_and_triangle() {
        let mut proj = Project::new_empty("ClickOrDragVertexTest");
        let poly = Footprint::new(
            "PolyRoom",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(0.0, 0.0),
                    Vec2::new(4.0, 0.0),
                    Vec2::new(4.0, 4.0),
                    Vec2::new(0.0, 4.0),
                ],
            },
        );
        let tri = Footprint::new(
            "TriRoom",
            ShapeGeometry::Tri {
                v: [Vec2::new(8.0, 4.0), Vec2::new(12.0, 4.0), Vec2::new(8.0, 0.0)],
            },
        );
        let (pid, tid) = (poly.id.clone(), tri.id.clone());
        let pr_p = Presence::new(&pid, PresenceRole::Occupied);
        let pr_t = Presence::new(&tid, PresenceRole::Occupied);
        let (pr_p_id, pr_t_id) = (pr_p.id.clone(), pr_t.id.clone());
        proj.floors[0].rooms.extend([pr_p, pr_t]);
        proj.footprints.extend([poly, tri]);

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 80.0;
        ed.viewport_mut().pan_y = 80.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Click-to-Move on Free-Draw Poly vertex 1 (4,0) -> follows mouse -> Click 2 drops at (5, -1)!
        ed.select_presence(&pr_p_id, false);
        ed.enter_poly_vertex_edit(&pid);
        let (v1x, v1y) = ed.viewport().w2s(Vec2::new(4.0, 0.0));
        let (d1x, d1y) = ed.viewport().w2s(Vec2::new(5.0, -1.0));
        ed.pointer_down(f64::from(v1x), f64::from(v1y), false, false, &settings);
        ed.pointer_up(); // Release without dragging -> arms click_move!
        assert!(ed.is_click_moving_vertex(), "Clicking vertex must arm click-to-move");
        ed.pointer_move(f64::from(d1x), f64::from(d1y), &settings);
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&pid).unwrap().geometry {
            assert!(pts[1].dist(Vec2::new(5.0, -1.0)) < 1e-6);
        }
        // Second click drops & commits!
        ed.pointer_down(f64::from(d1x), f64::from(d1y), false, false, &settings);
        ed.pointer_up();
        assert!(!ed.is_click_moving_vertex() && !ed.is_dragging());
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&pid).unwrap().geometry {
            assert!(pts[1].dist(Vec2::new(5.0, -1.0)) < 1e-6);
        }

        // 2. Classic Drag-to-Move on Poly vertex 1 STILL works immediately on release!
        let (d2x, d2y) = ed.viewport().w2s(Vec2::new(6.0, 0.0));
        ed.pointer_down(f64::from(d1x), f64::from(d1y), false, false, &settings);
        ed.pointer_move(f64::from(d2x), f64::from(d2y), &settings);
        ed.pointer_up();
        assert!(!ed.is_click_moving_vertex() && !ed.is_dragging());
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&pid).unwrap().geometry {
            assert!(pts[1].dist(Vec2::new(6.0, 0.0)) < 1e-6);
        }

        // 3. Click-to-Move + Esc cancel on Triangle apex v2 (8,0) restores cleanly!
        ed.exit_poly_vertex_edit();
        ed.select_presence(&pr_t_id, false);
        let (t2x, t2y) = ed.viewport().w2s(Vec2::new(8.0, 0.0));
        let (tm_x, tm_y) = ed.viewport().w2s(Vec2::new(10.0, -2.0));
        ed.pointer_down(f64::from(t2x), f64::from(t2y), false, false, &settings);
        ed.pointer_up();
        assert!(ed.is_click_moving_vertex());
        ed.pointer_move(f64::from(tm_x), f64::from(tm_y), &settings);
        assert!(ed.cancel_gesture());
        if let ShapeGeometry::Tri { v } = ed.project.footprint(&tid).unwrap().geometry {
            assert!(v[2].dist(Vec2::new(8.0, 0.0)) < 1e-6, "Esc during click-move must restore vertex");
        }
    }

    #[test]
    fn click_to_move_and_drag_all_room_sides_rect_circle_l_and_glued_wall() {
        use crate::model::{WallGlue, WallRef};
        let mut proj = Project::new_empty("ClickOrDragAllSidesTest");
        let rect = Footprint::new(
            "RectRoom",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let glued_b = Footprint::new(
            "GluedRight",
            ShapeGeometry::Rect {
                x: 4.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let circle = Footprint::new(
            "CircleRoom",
            ShapeGeometry::Circle {
                cx: 12.0,
                cy: 2.0,
                r: 2.0,
            },
        );
        let l_room = Footprint::new(
            "LRoom",
            ShapeGeometry::L {
                x: 0.0,
                y: 6.0,
                w: 5.0,
                h: 4.0,
                leg_w: 2.0,
                leg_h: 1.5,
                rotation: 0.0,
            },
        );
        let (rid, bid, cid, lid) = (
            rect.id.clone(),
            glued_b.id.clone(),
            circle.id.clone(),
            l_room.id.clone(),
        );
        let pr_r = Presence::new(&rid, PresenceRole::Occupied);
        let pr_b = Presence::new(&bid, PresenceRole::Occupied);
        let pr_c = Presence::new(&cid, PresenceRole::Occupied);
        let pr_l = Presence::new(&lid, PresenceRole::Occupied);
        let (pr_r_id, pr_c_id, pr_l_id) = (pr_r.id.clone(), pr_c.id.clone(), pr_l.id.clone());
        proj.floors[0].rooms.extend([pr_r, pr_b, pr_c, pr_l]);
        proj.footprints.extend([rect, glued_b, circle, l_room]);
        // Glue RectRoom's East wall (edge 1) to GluedRight's West wall (edge 3)
        proj.glues.push(WallGlue::new(
            WallRef {
                fp_id: rid.clone(),
                edge_index: 1,
            },
            WallRef {
                fp_id: bid.clone(),
                edge_index: 3,
            },
        ));

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 80.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Click-to-move Rectangle South side (midpoint at (2.0, 3.0)) -> move to y = 5.0 -> click to place!
        ed.select_presence(&pr_r_id, false);
        let (sx, sy) = ed.viewport().w2s(Vec2::new(2.0, 3.0));
        let (dx, dy) = ed.viewport().w2s(Vec2::new(2.0, 5.0));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_up();
        assert!(
            ed.is_click_moving_vertex(),
            "Clicking Rect side without dragging must arm click-move"
        );
        ed.pointer_move(f64::from(dx), f64::from(dy), &settings);
        ed.pointer_down(f64::from(dx), f64::from(dy), false, false, &settings);
        ed.pointer_up();
        assert!(!ed.is_dragging());
        if let ShapeGeometry::Rect { h, .. } = ed.project.footprint(&rid).unwrap().geometry {
            assert!((h - 5.0).abs() < 1e-6, "Rect height should be 5.0, got {h}");
        }

        // 2. Classic drag on Rect South side STILL commits immediately on release!
        let (d2x, d2y) = ed.viewport().w2s(Vec2::new(2.0, 3.0));
        ed.pointer_down(f64::from(dx), f64::from(dy), false, false, &settings);
        ed.pointer_move(f64::from(d2x), f64::from(d2y), &settings);
        ed.pointer_up();
        assert!(!ed.is_dragging());
        if let ShapeGeometry::Rect { h, .. } = ed.project.footprint(&rid).unwrap().geometry {
            assert!((h - 3.0).abs() < 1e-6, "Rect drag back to 3.0, got {h}");
        }

        // 3. Click-to-move Circle Radius handle at (14.0, 2.0) -> move to (15.5, 2.0) -> click to commit!
        ed.select_presence(&pr_c_id, false);
        let (cx0, cy0) = ed.viewport().w2s(Vec2::new(14.0, 2.0));
        let (cx1, cy1) = ed.viewport().w2s(Vec2::new(15.5, 2.0));
        ed.pointer_down(f64::from(cx0), f64::from(cy0), false, false, &settings);
        ed.pointer_up();
        assert!(ed.is_click_moving_vertex(), "Clicking Circle radius handle must arm click-move");
        ed.pointer_move(f64::from(cx1), f64::from(cy1), &settings);
        ed.pointer_down(f64::from(cx1), f64::from(cy1), false, false, &settings);
        ed.pointer_up();
        if let ShapeGeometry::Circle { r, .. } = ed.project.footprint(&cid).unwrap().geometry {
            assert!((r - 3.5).abs() < 1e-6, "Circle radius should be 3.5, got {r}");
        }

        // 4. Click-to-move L-Room outer South side midpoint at (2.5, 10.0) -> move to y = 12.0 -> click!
        ed.select_presence(&pr_l_id, false);
        let (lx0, ly0) = ed.viewport().w2s(Vec2::new(2.5, 10.0));
        let (lx1, ly1) = ed.viewport().w2s(Vec2::new(2.5, 12.0));
        ed.pointer_down(f64::from(lx0), f64::from(ly0), false, false, &settings);
        ed.pointer_up();
        assert!(ed.is_click_moving_vertex(), "Clicking L-Room side must arm click-move");
        ed.pointer_move(f64::from(lx1), f64::from(ly1), &settings);
        ed.pointer_down(f64::from(lx1), f64::from(ly1), false, false, &settings);
        ed.pointer_up();
        if let ShapeGeometry::L { h, .. } = ed.project.footprint(&lid).unwrap().geometry {
            assert!((h - 6.0).abs() < 1e-6, "L-Room height should be 6.0, got {h}");
        }

        // 5. Click-to-move Glued Wall Seam directly at (4.0, 1.5) -> move to x = 5.0 -> click!
        ed.clear_selection();
        let (gx0, gy0) = ed.viewport().w2s(Vec2::new(4.0, 1.5));
        let (gx1, gy1) = ed.viewport().w2s(Vec2::new(5.0, 1.5));
        ed.pointer_down(f64::from(gx0), f64::from(gy0), false, false, &settings);
        ed.pointer_up();
        assert!(ed.is_click_moving_vertex(), "Clicking glued seam must arm click-move");
        ed.pointer_move(f64::from(gx1), f64::from(gy1), &settings);
        ed.pointer_down(f64::from(gx1), f64::from(gy1), false, false, &settings);
        ed.pointer_up();
        if let ShapeGeometry::Rect { w, .. } = ed.project.footprint(&rid).unwrap().geometry {
            assert!((w - 5.0).abs() < 1e-6, "Left glued rect must grow to 5.0, got {w}");
        }
        if let ShapeGeometry::Rect { x, w, .. } = ed.project.footprint(&bid).unwrap().geometry {
            assert!((x - 5.0).abs() < 1e-6 && (w - 3.0).abs() < 1e-6);
        }
    }

    #[test]
    fn snap_override_coverage_across_all_shapes_resize_click_move_and_drag_promoted() {
        use crate::editor::FreeDrawSnapOverride;
        use crate::model::SnapOptionKind;

        let mut proj = Project::new_empty("SnapOverrideAllShapesTest");
        // Reference target room: x=10..14 (midpoint X = 12.0), y=10..14 (midpoint Y = 12.0)
        let target = Footprint::new(
            "TargetRoom",
            ShapeGeometry::Rect {
                x: 10.0,
                y: 10.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let rect = Footprint::new(
            "RectA",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            },
        );
        let circle = Footprint::new(
            "CircleA",
            ShapeGeometry::Circle {
                cx: 6.0,
                cy: 2.0,
                r: 1.5,
            },
        );
        let l_room = Footprint::new(
            "LRoomA",
            ShapeGeometry::L {
                x: 0.0,
                y: 5.0,
                w: 8.0,
                h: 4.0,
                leg_w: 3.0,
                leg_h: 1.5,
                rotation: 0.0,
            },
        );
        let tri = Footprint::new(
            "TriA",
            ShapeGeometry::Tri {
                v: [Vec2::new(16.0, 4.0), Vec2::new(20.0, 4.0), Vec2::new(16.0, 0.0)],
            },
        );

        let (rid, cid, lid, tid) = (
            rect.id.clone(),
            circle.id.clone(),
            l_room.id.clone(),
            tri.id.clone(),
        );
        let pr_t = Presence::new(&target.id, PresenceRole::Occupied);
        let pr_r = Presence::new(&rid, PresenceRole::Occupied);
        let pr_c = Presence::new(&cid, PresenceRole::Occupied);
        let pr_l = Presence::new(&lid, PresenceRole::Occupied);
        let pr_tri = Presence::new(&tid, PresenceRole::Occupied);
        let (pr_r_id, pr_c_id, pr_l_id, pr_tri_id) =
            (pr_r.id.clone(), pr_c.id.clone(), pr_l.id.clone(), pr_tri.id.clone());
        proj.floors[0]
            .rooms
            .extend([pr_t, pr_r, pr_c, pr_l, pr_tri]);
        proj.footprints.extend([target, rect, circle, l_room, tri]);

        let settings = AppSettings {
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.set_canvas_size(1400.0, 900.0);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 80.0;
        ed.viewport_mut().zoom = 40.0;

        // 1. Rectangle East side click-move + Only(Midpoint) hovering TargetRoom's top midpoint (12.0, 10.0)
        ed.select_presence(&pr_r_id, false);
        let (ex, ey) = ed.viewport().w2s(Vec2::new(4.0, 1.5));
        ed.pointer_down(f64::from(ex), f64::from(ey), false, false, &settings);
        ed.pointer_up();
        assert!(ed.supports_snap_override());
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::Only(SnapOptionKind::Midpoint)));
        let (mx, my) = ed.viewport().w2s(Vec2::new(12.08, 10.06));
        ed.pointer_move(f64::from(mx), f64::from(my), &settings);
        ed.pointer_down(f64::from(mx), f64::from(my), false, false, &settings);
        ed.pointer_up();
        assert!(ed.free_draw_snap_override.is_none(), "Override must clear after commit");
        if let ShapeGeometry::Rect { w, .. } = ed.project.footprint(&rid).unwrap().geometry {
            assert!((w - 12.0).abs() < 1e-6, "Rect East side should snap to midpoint X=12.0, got {w}");
        }

        // 2. Circle Radius hold-drag -> Shift+Right-Click promotes to click-move -> Only(Vertex) snaps to TargetRoom corner (10.0, 10.0)!
        ed.select_presence(&pr_c_id, false);
        let (crx, cry) = ed.viewport().w2s(Vec2::new(7.5, 2.0));
        let (drag_x, drag_y) = ed.viewport().w2s(Vec2::new(8.5, 2.0));
        ed.pointer_down(f64::from(crx), f64::from(cry), false, false, &settings);
        ed.pointer_move(f64::from(drag_x), f64::from(drag_y), &settings);
        assert!(ed.supports_snap_override());
        ed.promote_active_drag_to_click_move();
        ed.pointer_up(); // Releasing LMB after Shift+Right-Click must NOT end resize!
        assert!(ed.is_click_moving_vertex());
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::Only(SnapOptionKind::Vertex)));
        let (vx, vy) = ed.viewport().w2s(Vec2::new(10.05, 10.05));
        ed.pointer_move(f64::from(vx), f64::from(vy), &settings);
        ed.pointer_down(f64::from(vx), f64::from(vy), false, false, &settings);
        ed.pointer_up();
        assert!(ed.free_draw_snap_override.is_none());
        let expected_r = Vec2::new(6.0, 2.0).dist(Vec2::new(10.0, 10.0));
        if let ShapeGeometry::Circle { r, .. } = ed.project.footprint(&cid).unwrap().geometry {
            assert!(
                (r - expected_r).abs() < 1e-5,
                "Circle radius should pass through snapped vertex (10,10): expected {expected_r}, got {r}"
            );
        }

        // 3. L-Room LInnerV side click-move + Only(Center) hovering CircleA center (6.0, 2.0) -> leg_w snaps to 6.0!
        ed.select_presence(&pr_l_id, false);
        let (lvx, lvy) = ed.viewport().w2s(Vec2::new(3.0, 6.25));
        ed.pointer_down(f64::from(lvx), f64::from(lvy), false, false, &settings);
        ed.pointer_up();
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::Only(SnapOptionKind::Center)));
        let (ccx, ccy) = ed.viewport().w2s(Vec2::new(6.04, 2.05));
        ed.pointer_move(f64::from(ccx), f64::from(ccy), &settings);
        ed.pointer_down(f64::from(ccx), f64::from(ccy), false, false, &settings);
        ed.pointer_up();
        if let ShapeGeometry::L { leg_w, .. } = ed.project.footprint(&lid).unwrap().geometry {
            assert!((leg_w - 6.0).abs() < 1e-6, "L-Room inner vertical wall should snap to Circle center X=6.0, got {leg_w}");
        }

        // 4. Triangle vertex click-move + Mid Between 2 Points between (10,10) and (14,14) -> exact (12,12)!
        ed.select_presence(&pr_tri_id, false);
        let (tvx, tvy) = ed.viewport().w2s(Vec2::new(16.0, 0.0));
        ed.pointer_down(f64::from(tvx), f64::from(tvy), false, false, &settings);
        ed.pointer_up();
        ed.set_free_draw_snap_override(Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
            first_pt: None,
            preview_pt: Vec2::ZERO,
        }));
        let (p1x, p1y) = ed.viewport().w2s(Vec2::new(10.04, 10.04));
        ed.pointer_down(f64::from(p1x), f64::from(p1y), false, false, &settings);
        ed.pointer_up();
        assert!(ed.is_click_moving_vertex(), "M2P 1st click must keep resize active");
        let (p2x, p2y) = ed.viewport().w2s(Vec2::new(14.03, 14.02));
        ed.pointer_move(f64::from(p2x), f64::from(p2y), &settings);
        ed.pointer_down(f64::from(p2x), f64::from(p2y), false, false, &settings);
        ed.pointer_up();
        assert!(!ed.is_dragging() && ed.free_draw_snap_override.is_none());
        if let ShapeGeometry::Tri { v } = ed.project.footprint(&tid).unwrap().geometry {
            assert!(
                v[2].dist(Vec2::new(12.0, 12.0)) < 1e-5,
                "Triangle vertex must land at exact M2P (12,12), got {:?}",
                v[2]
            );
        }
    }

    #[test]
    fn settings_autosave_theme_canvas_bg_and_keybinds_roundtrip() {
        use crate::model::{AutosaveInterval, Keybind, ShortcutAction, UiTheme};

        // 1. Legacy settings JSON without new fields deserializes cleanly with defaults
        let legacy_json = r#"{"unit":"meters","snap":true,"grid":true,"grid_step_m":0.5}"#;
        let mut s: AppSettings = serde_json::from_str(legacy_json).unwrap();
        s.sanitize();
        assert!(s.autosave_enabled);
        assert_eq!(s.autosave_interval, AutosaveInterval::Instant);
        assert_eq!(s.ui_theme, UiTheme::Dark);
        assert_eq!(s.canvas_bg_hex, "#F7F6F1");
        assert_eq!(
            s.keybinds.match_key(true, false, false, "s"),
            Some(ShortcutAction::Save)
        );

        // 2. Custom autosave clamping, canvas hex normalization, and theme persistence
        s.autosave_enabled = false;
        s.autosave_interval = AutosaveInterval::Custom { seconds: 9999 };
        s.ui_theme = UiTheme::Light;
        s.canvas_bg_hex = "#16324f".into();
        s.sanitize();
        assert_eq!(s.autosave_interval, AutosaveInterval::Custom { seconds: 3600 });
        assert_eq!(s.canvas_bg_hex, "#16324F");
        assert_eq!(s.autosave_interval.delay_ms(), 3_600_000);

        s.canvas_bg_hex = "not-a-color".into();
        s.sanitize();
        assert_eq!(s.canvas_bg_hex, "#F7F6F1");

        // 3. Keybind assign, conflict moving, 2-key sequence matching, remove, & reset
        let moved = s
            .keybinds
            .assign(ShortcutAction::ToolRotate, Keybind::single("R"));
        assert_eq!(moved, vec![ShortcutAction::ToolRect]);
        assert_eq!(
            s.keybinds.match_key(false, false, false, "R"),
            Some(ShortcutAction::ToolRotate)
        );
        assert!(s.keybinds.bindings_for(ShortcutAction::ToolRect).is_empty());

        // Assign 2-key sequence "DR" to Draw Rectangle
        let seq_kb = Keybind::parse("dr").unwrap();
        assert!(seq_kb.is_two_key_sequence());
        s.keybinds.assign(ShortcutAction::ToolRect, seq_kb.clone());
        assert!(s.keybinds.has_sequence_prefix('D'));
        assert_eq!(
            s.keybinds.match_sequence('d', 'r'),
            Some(ShortcutAction::ToolRect)
        );

        // JSON round-trip preserves everything cleanly
        let raw = serde_json::to_string_pretty(&s).unwrap();
        let mut loaded: AppSettings = serde_json::from_str(&raw).unwrap();
        loaded.sanitize();
        assert!(!loaded.autosave_enabled);
        assert_eq!(loaded.ui_theme, UiTheme::Light);
        assert_eq!(
            loaded.keybinds.match_sequence('D', 'R'),
            Some(ShortcutAction::ToolRect)
        );

        // Remove & Reset All
        assert!(loaded.keybinds.remove(ShortcutAction::ToolRect, &seq_kb));
        assert_eq!(loaded.keybinds.match_sequence('D', 'R'), None);
        loaded.keybinds.reset_all();
        assert_eq!(
            loaded.keybinds.match_key(false, false, false, "R"),
            Some(ShortcutAction::ToolRect)
        );
        assert_eq!(
            loaded.keybinds.match_key(true, true, false, "Z"),
            Some(ShortcutAction::Redo)
        );
    }

    #[test]
    fn separated_glued_walls_show_dashed_vertex_connector_and_remain_draggable_and_unglueable() {
        use crate::model::{WallGlue, WallRef};

        let mut proj = Project::new_empty("InvisibleGlueTest");
        // Two rectangles initially sharing their East/West plane at x = 4.0:
        // Room A: x=0..4, y=0..4 ; Room B: x=4..8, y=0..4
        let ra = Footprint::new(
            "Room A",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let rb = Footprint::new(
            "Room B",
            ShapeGeometry::Rect {
                x: 4.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let (aid, bid) = (ra.id.clone(), rb.id.clone());
        let pr_a = Presence::new(&aid, PresenceRole::Occupied);
        let pr_b = Presence::new(&bid, PresenceRole::Occupied);
        let pr_b_id = pr_b.id.clone();
        proj.floors[0].rooms.extend([pr_a, pr_b]);
        proj.footprints.extend([ra, rb]);
        proj.glues.push(WallGlue::new(
            WallRef {
                fp_id: aid.clone(),
                edge_index: 1, // East of Room A (x=4)
            },
            WallRef {
                fp_id: bid.clone(),
                edge_index: 3, // West of Room B (x=4)
            },
        ));

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 80.0;
        ed.viewport_mut().zoom = 40.0;

        // Initially overlapping -> solid seam (`separated == false`) from (4,0) to (4,4)
        let s0 = ed.active_floor_glue_seams();
        assert_eq!(s0.len(), 1);
        assert!(!s0[0].separated);

        // Shrink Room B's North wall down to y = 6..10 (move Room B's y via resizing or sliding apart on same x=4 plane)
        if let Some(fp) = ed.project.footprint_mut(&bid) {
            fp.geometry = ShapeGeometry::Rect {
                x: 4.0,
                y: 7.0,
                w: 4.0,
                h: 3.0,
                rotation: 0.0,
            };
        }

        // Now separated! Must emit dashed connector from Room A's SE corner (4,4) to Room B's NW corner (4,7)
        let s1 = ed.active_floor_glue_seams();
        assert_eq!(s1.len(), 1);
        assert!(s1[0].separated, "Separated glued walls must be flagged separated=true");
        assert!(s1[0].seg_a.dist(Vec2::new(4.0, 4.0)) < 1e-6);
        assert!(s1[0].seg_b.dist(Vec2::new(4.0, 7.0)) < 1e-6);

        // Dragging the midpoint of the dashed connector at (4, 5.5) moves BOTH glued walls to x = 5.5!
        let _ = pr_b_id;
        let (mx, my) = ed.viewport().w2s(Vec2::new(4.0, 5.5));
        let (tx, ty) = ed.viewport().w2s(Vec2::new(5.5, 5.5));
        ed.pointer_down(f64::from(mx), f64::from(my), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        ed.pointer_up();
        if let ShapeGeometry::Rect { w, .. } = ed.project.footprint(&aid).unwrap().geometry {
            assert!((w - 5.5).abs() < 1e-5, "Room A East wall should move to 5.5, got {w}");
        }
        if let ShapeGeometry::Rect { x, w, .. } = ed.project.footprint(&bid).unwrap().geometry {
            assert!(
                (x - 5.5).abs() < 1e-5 && (w - 2.5).abs() < 1e-5,
                "Room B West wall should move to 5.5 (w=2.5), got x={x} w={w}"
            );
        }

        // Clicking the dashed connector midpoint with Tool::Glue cleanly unglues it!
        ed.set_tool(Tool::Glue);
        let (ux, uy) = ed.viewport().w2s(Vec2::new(5.5, 5.5));
        ed.pointer_down(f64::from(ux), f64::from(uy), false, false, &settings);
        ed.pointer_up();
        assert!(ed.project.glues.is_empty(), "Clicking dashed glue connector with Glue tool must unglue");
    }

    #[test]
    fn polygon_and_triangle_draggable_midpoints_normal_length_preserved_vs_shift_conforms_to_locks() {
        use crate::geometry::HandleId;
        use crate::model::VertexLock;

        // 1. Trapezoid polygon: top edge 0->1 has length 4.0:
        //    v0=(0,0) [AxisY], v1=(4,0) [AxisCustom along (4,0)->(5,4)], v2=(5,4) [Unlocked], v3=(0,4) [Unlocked]
        let mut proj = Project::new_empty("PolyMidpointsTest");
        let mut poly = Footprint::new(
            "Trapezoid",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(0.0, 0.0),
                    Vec2::new(4.0, 0.0),
                    Vec2::new(5.0, 4.0),
                    Vec2::new(0.0, 4.0),
                ],
            },
        );
        poly.set_vertex_lock(0, VertexLock::AxisY);
        poly.set_vertex_lock(
            1,
            VertexLock::AxisCustom {
                angle_rad: (4.0_f64).atan2(1.0),
            },
        );
        let poly_area0 = poly.geometry.area();
        let pid = poly.id.clone();

        let mut tri = Footprint::new(
            "TriMid",
            ShapeGeometry::Tri {
                v: [Vec2::new(10.0, 0.0), Vec2::new(14.0, 0.0), Vec2::new(10.0, 3.0)],
            },
        );
        tri.area_lock = true;
        tri.area_target = Some(6.0);
        tri.set_vertex_lock(2, VertexLock::Fixed); // Apex (10,3) is Fixed; edge 0->1 is base length 4.0
        let tid = tri.id.clone();

        let pr_p = Presence::new(&pid, PresenceRole::Occupied);
        let pr_t = Presence::new(&tid, PresenceRole::Occupied);
        let (pr_p_id, pr_t_id) = (pr_p.id.clone(), pr_t.id.clone());
        proj.floors[0].rooms.extend([pr_p, pr_t]);
        proj.footprints.extend([poly, tri]);

        let settings = AppSettings {
            snap: false,
            grid: false,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.viewport_mut().pan_x = 120.0;
        ed.viewport_mut().pan_y = 120.0;
        ed.viewport_mut().zoom = 40.0;

        // Verify Poly vertex-edit mode exposes PolyMid handles alongside Vertex handles
        ed.select_presence(&pr_p_id, false);
        ed.enter_poly_vertex_edit(&pid);
        let hs = ed.active_handles_scaled(&settings);
        assert!(hs.iter().any(|h| h.id == HandleId::PolyMid(0)));
        assert!(hs.iter().any(|h| h.id == HandleId::Vertex(0)));

        // A. Normal midpoint drag (NO Shift, Area Unlocked) on edge 0->1 (midpoint (2,0)) to (2.5, -1.0):
        //    Side length MUST stay strictly 4.0!
        let (m0x, m0y) = ed.viewport().w2s(Vec2::new(2.0, 0.0));
        let (t1x, t1y) = ed.viewport().w2s(Vec2::new(2.5, -1.0));
        ed.pointer_down(f64::from(m0x), f64::from(m0y), false, false, &settings);
        ed.pointer_move(f64::from(t1x), f64::from(t1y), &settings);
        ed.pointer_up();
        if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&pid).unwrap().geometry {
            assert!(
                (pts[0].dist(pts[1]) - 4.0).abs() < 1e-6,
                "Normal midpoint drag must preserve edge length 4.0, got {}",
                pts[0].dist(pts[1])
            );
            assert!(pts[0].dist(Vec2::new(0.5, -1.0)) < 1e-6);
            assert!(pts[1].dist(Vec2::new(4.5, -1.0)) < 1e-6);
        }
        ed.undo();

        // B. Normal midpoint CLICK-MOVE with Area LOCKED -> side length STILL stays 4.0 AND area stays exact!
        ed.toggle_area_lock(&pid, true);
        let (t2x, t2y) = ed.viewport().w2s(Vec2::new(2.0, -1.0));
        ed.pointer_down(f64::from(m0x), f64::from(m0y), false, false, &settings);
        ed.pointer_up(); // Click-move armed!
        assert!(ed.is_click_moving_vertex());
        ed.pointer_move(f64::from(t2x), f64::from(t2y), &settings);
        ed.pointer_down(f64::from(t2x), f64::from(t2y), false, false, &settings);
        ed.pointer_up();
        let fp_after = ed.project.footprint(&pid).unwrap();
        assert!(
            (fp_after.geometry.area() - poly_area0).abs() < 1e-4,
            "Locked area must stay {poly_area0}, got {}",
            fp_after.geometry.area()
        );
        if let ShapeGeometry::Poly { pts } = &fp_after.geometry {
            assert!(
                (pts[0].dist(pts[1]) - 4.0).abs() < 1e-6,
                "Area-locked normal midpoint drag must still preserve edge length 4.0, got {}",
                pts[0].dist(pts[1])
            );
        }
        ed.undo();

        // C. SHIFT + Midpoint CLICK-MOVE (Area LOCKED):
        //    Drag top midpoint (2,0) down to y = 2.0 while holding Shift:
        //    v0 slides down AxisY to (0, 2.0); v1 slides along slanted AxisCustom (dx/dy = 1/4) to (4.5, 2.0)!
        //    Wall length changes from 4.0 to 4.5, conforming to vertex locks, AND area stays exact!
        let (t3x, t3y) = ed.viewport().w2s(Vec2::new(2.0, 2.0));
        ed.shift_held = true;
        ed.pointer_down(f64::from(m0x), f64::from(m0y), false, false, &settings);
        ed.pointer_up();
        assert!(ed.is_click_moving_vertex());
        ed.pointer_move(f64::from(t3x), f64::from(t3y), &settings);
        ed.pointer_down(f64::from(t3x), f64::from(t3y), false, false, &settings);
        ed.pointer_up();
        ed.shift_held = false;
        let fp_shift = ed.project.footprint(&pid).unwrap();
        assert!(
            (fp_shift.geometry.area() - poly_area0).abs() < 1e-4,
            "Shift midpoint drag under area lock must preserve area {poly_area0}, got {}",
            fp_shift.geometry.area()
        );
        if let ShapeGeometry::Poly { pts } = &fp_shift.geometry {
            assert!(
                pts[0].dist(Vec2::new(0.0, 2.0)) < 1e-5,
                "v0 must stay on AxisY -> (0, 2), got {:?}",
                pts[0]
            );
            assert!(
                pts[1].dist(Vec2::new(4.5, 2.0)) < 1e-5,
                "v1 must slide along slanted custom axis -> (4.5, 2), got {:?}",
                pts[1]
            );
            assert!(
                (pts[0].dist(pts[1]) - 4.5).abs() < 1e-5,
                "Shift midpoint drag must conform wall length to 4.5, got {}",
                pts[0].dist(pts[1])
            );
        }

        // D. Triangle midpoint drag (Area LOCKED, opposite apex Fixed):
        //    Base edge 0->1 ((10,0)->(14,0), length 4.0) glides along its rigid iso-area rail!
        ed.exit_poly_vertex_edit();
        ed.select_presence(&pr_t_id, false);
        let (tm0x, tm0y) = ed.viewport().w2s(Vec2::new(12.0, 0.0));
        let (tm1x, tm1y) = ed.viewport().w2s(Vec2::new(13.5, 2.0));
        ed.pointer_down(f64::from(tm0x), f64::from(tm0y), false, false, &settings);
        ed.pointer_move(f64::from(tm1x), f64::from(tm1y), &settings);
        ed.pointer_up();
        let tri_after = ed.project.footprint(&tid).unwrap();
        assert!(
            (tri_after.geometry.area() - 6.0).abs() < 1e-5,
            "Triangle locked area must stay 6.0, got {}",
            tri_after.geometry.area()
        );
        if let ShapeGeometry::Tri { v } = tri_after.geometry {
            assert!(
                (v[0].dist(v[1]) - 4.0).abs() < 1e-5,
                "Triangle midpoint drag must preserve base length 4.0, got {}",
                v[0].dist(v[1])
            );
            assert!(v[2].dist(Vec2::new(10.0, 3.0)) < 1e-5, "Fixed apex must not move");
            assert!((v[0].x - 11.5).abs() < 1e-5 && (v[0].y).abs() < 1e-5);
        }
    }

    #[test]
    fn shift_on_fixed_vertex_of_area_locked_polygon_never_moves_or_snaps_perp() {
        use crate::model::VertexLock;

        // Reproduces exact bug: area-locked polygon with vertex 0 set to Free lock (Fixed) and
        // other vertices Unlocked, plus a slanted neighbor room nearby with Perpendicular snap ON!
        let mut proj = Project::new_empty("ShiftFixedVertexBugTest");
        let neighbor = Footprint::new(
            "SlantedNeighbor",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(-12.0, -2.0),
                    Vec2::new(-4.0, -6.0),
                    Vec2::new(-2.0, 2.0),
                    Vec2::new(-10.0, 4.0),
                ],
            },
        );
        let orig_pts = vec![
            Vec2::new(2.0, 0.0),
            Vec2::new(6.0, 4.0),
            Vec2::new(4.0, 10.0),
            Vec2::new(-2.0, 9.0),
        ];
        let mut poly = Footprint::new(
            "LockedPoly",
            ShapeGeometry::Poly {
                pts: orig_pts.clone(),
            },
        );
        let orig_area = poly.geometry.area();
        poly.area_lock = true;
        poly.area_target = Some(orig_area);
        poly.set_vertex_lock(0, VertexLock::Fixed); // Free lock!
        let pid = poly.id.clone();

        let pr_n = Presence::new(&neighbor.id, PresenceRole::Occupied);
        let pr_p = Presence::new(&pid, PresenceRole::Occupied);
        let pr_p_id = pr_p.id.clone();
        proj.floors[0].rooms.extend([pr_n, pr_p]);
        proj.footprints.extend([neighbor, poly]);

        let settings = AppSettings {
            snap: true,
            grid: true,
            ..AppSettings::default()
        };
        let mut ed = EditorState::open(proj);
        ed.set_canvas_size(1200.0, 800.0);
        ed.viewport_mut().pan_x = 500.0;
        ed.viewport_mut().pan_y = 260.0;
        ed.viewport_mut().zoom = 25.0;

        ed.select_presence(&pr_p_id, false);
        ed.enter_poly_vertex_edit(&pid);
        ed.shift_held = true;

        let (v0x, v0y) = ed.viewport().w2s(orig_pts[0]);
        ed.pointer_down(f64::from(v0x), f64::from(v0y), false, false, &settings);
        // Sweep cursor across several positions including directly along neighbor perpendicular lines!
        for target in [
            Vec2::new(2.1, -0.3),
            Vec2::new(1.8, -0.4),
            Vec2::new(3.0, 1.5),
            Vec2::new(0.0, -2.0),
        ] {
            let (tx, ty) = ed.viewport().w2s(target);
            ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
            assert!(
                ed.active_snaps.is_empty(),
                "Pinned Fixed vertex under Shift must not trigger stray Perp/Parallel snaps"
            );
            if let ShapeGeometry::Poly { pts } = &ed.project.footprint(&pid).unwrap().geometry {
                for (idx, (&a, &b)) in pts.iter().zip(orig_pts.iter()).enumerate() {
                    assert!(
                        a.dist(b) < 1e-9,
                        "Vertex {idx} glitched under Shift on Fixed vertex! Expected {b:?}, got {a:?}"
                    );
                }
            }
        }
        ed.pointer_up();
    }

    #[test]
    fn vertex_lock_automatic_option_restores_auto_inference_and_tracks_neighbors() {
        use crate::model::VertexLock;

        let mut proj = Project::new_empty("AutoLockOptionTest");
        // Neighbor rect with corner at (4, 0)
        let neighbor = Footprint::new(
            "Neighbor",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        // Triangle touching neighbor corner (4, 0) at vertex 0
        let tri = Footprint::new(
            "TriAuto",
            ShapeGeometry::Tri {
                v: [Vec2::new(4.0, 0.0), Vec2::new(8.0, 0.0), Vec2::new(4.0, 4.0)],
            },
        );
        let (nid, tid) = (neighbor.id.clone(), tri.id.clone());
        let pr_n = Presence::new(&nid, PresenceRole::Occupied);
        let pr_t = Presence::new(&tid, PresenceRole::Occupied);
        let pr_n_id = pr_n.id.clone();
        proj.floors[0].rooms.extend([pr_n, pr_t]);
        proj.footprints.extend([neighbor, tri]);

        let mut ed = EditorState::open(proj);
        ed.refresh_active_floor_auto_vertex_locks();

        // Initially automatic -> detects Fixed at vertex 0 (touching neighbor corner (4,0))
        assert_eq!(ed.project.footprint(&tid).unwrap().vertex_lock(0), VertexLock::Fixed);
        assert!(!ed.project.footprint(&tid).unwrap().is_vertex_lock_manual(0));

        // User manually overrides vertex 0 to AxisX -> stays manual even across refreshes
        ed.set_vertex_lock(&tid, 0, VertexLock::AxisX);
        ed.refresh_active_floor_auto_vertex_locks();
        assert_eq!(ed.project.footprint(&tid).unwrap().vertex_lock(0), VertexLock::AxisX);
        assert!(ed.project.footprint(&tid).unwrap().is_vertex_lock_manual(0));

        // Preview shows Automatic would detect Fixed
        assert_eq!(ed.preview_auto_vertex_lock(&tid, 0), VertexLock::Fixed);

        // User selects "Automatic" in dropdown -> restores non-manual state & immediately applies Fixed!
        ed.set_vertex_lock_automatic(&tid, 0);
        assert!(!ed.project.footprint(&tid).unwrap().is_vertex_lock_manual(0));
        assert_eq!(ed.project.footprint(&tid).unwrap().vertex_lock(0), VertexLock::Fixed);

        // Deleting neighbor dynamically updates vertex 0 to Unlocked because it's back in Automatic mode!
        ed.select_presence(&pr_n_id, false);
        ed.delete_selected();
        assert_eq!(ed.project.footprint(&tid).unwrap().vertex_lock(0), VertexLock::Unlocked);
        assert!(!ed.project.footprint(&tid).unwrap().is_vertex_lock_manual(0));

        // Undo restores neighbor & Fixed; second undo restores manual AxisX!
        ed.undo();
        assert_eq!(ed.project.footprint(&tid).unwrap().vertex_lock(0), VertexLock::Fixed);
        ed.undo();
        assert_eq!(ed.project.footprint(&tid).unwrap().vertex_lock(0), VertexLock::AxisX);
        assert!(ed.project.footprint(&tid).unwrap().is_vertex_lock_manual(0));
    }

    #[test]
    fn v070_check1_cross_floor_auto_vertex_locks_refresh_and_preserve_manual() {
        use crate::model::VertexLock;

        // 1. Place a 4 x 4 m rectangle from (0,0) to (4,4) on both floors using a shared footprint.
        let mut proj = Project::new_empty("CrossFloorAutoLockRegression");
        let f1_id = proj.floors[0].id.clone();
        let rect = Footprint::new(
            "Shared Rect",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let rect_id = rect.id.clone();
        proj.footprints.push(rect);
        let pr_rect_f1 = Presence::new(&rect_id, PresenceRole::Occupied);
        let pr_rect_f1_id = pr_rect_f1.id.clone();
        proj.floor_mut(&f1_id).unwrap().rooms.push(pr_rect_f1);

        let mut ed = EditorState::open(proj);
        ed.add_floor();
        let f2_id = ed.active_floor_id.clone();
        ed.switch_floor(&f1_id);
        ed.show_on_other_floors(&rect_id, &[(f2_id.clone(), PresenceRole::Occupied)]);

        // 2. On floor 2 only, add a triangle at (4,4), (7,4), (4,7) with no explicit glue.
        ed.switch_floor(&f2_id);
        let tri = Footprint::new(
            "Floor 2 Tri",
            ShapeGeometry::Tri {
                v: [Vec2::new(4.0, 4.0), Vec2::new(7.0, 4.0), Vec2::new(4.0, 7.0)],
            },
        );
        let tri_id = tri.id.clone();
        ed.project.footprints.push(tri);
        let pr_tri = Presence::new(&tri_id, PresenceRole::Occupied);
        let pr_tri_id = pr_tri.id.clone();
        ed.project.floor_mut(&f2_id).unwrap().rooms.push(pr_tri);
        ed.refresh_all_floors_auto_vertex_locks();

        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Fixed);
        assert!(!ed.project.footprint(&tri_id).unwrap().is_vertex_lock_manual(0));
        assert_eq!(ed.preview_auto_vertex_lock(&tri_id, 0), VertexLock::Fixed);

        // 3. On floor 1, nudge the rectangle 1 m left. Return to floor 2 without editing there.
        ed.switch_floor(&f1_id);
        ed.select_presence(&pr_rect_f1_id, false);
        ed.nudge_selection(-1.0, 0.0);

        // Saved project data is already fresh even before switching floors!
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Unlocked);

        // 4. Return to floor 2: badge, Automatic preview, AND next solver drag all agree on Unlocked.
        ed.switch_floor(&f2_id);
        ed.select_presence(&pr_tri_id, false);
        let badge_lock = ed
            .active_vertex_lock_badges()
            .into_iter()
            .find(|b| b.fp_id == tri_id && b.vertex_idx == 0)
            .map(|b| b.lock);
        assert_eq!(badge_lock, Some(VertexLock::Unlocked));
        assert_eq!(ed.preview_auto_vertex_lock(&tri_id, 0), VertexLock::Unlocked);

        // Next solver operation (`DragGesture::Resize` with Shift held) reads Unlocked and moves freely.
        let settings = AppSettings {
            snap: false,
            ..AppSettings::default()
        };
        ed.tool = Tool::Select;
        ed.shift_held = true;
        let vp = ed.viewport();
        let (sx0, sy0) = vp.w2s(Vec2::new(4.0, 4.0));
        let (sx1, sy1) = vp.w2s(Vec2::new(4.5, 4.5));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        let moved_v0 = match &ed.project.footprint(&tri_id).unwrap().geometry {
            ShapeGeometry::Tri { v } => v[0],
            _ => unreachable!(),
        };
        assert!(moved_v0.dist(Vec2::new(4.5, 4.5)) < 1e-3, "expected Shift-drag on Unlocked v0 to reach (4.5,4.5), got {moved_v0:?}");
        ed.cancel_gesture();
        ed.shift_held = false;

        // Undo restores Fixed; Redo returns Unlocked.
        assert!(ed.undo().is_some());
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Fixed);
        assert_eq!(ed.preview_auto_vertex_lock(&tri_id, 0), VertexLock::Fixed);
        assert!(ed.redo().is_some());
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Unlocked);
        assert_eq!(ed.preview_auto_vertex_lock(&tri_id, 0), VertexLock::Unlocked);

        // Also test Move drag and numeric geometry edit on Floor 1 updating Floor 2 triangle locks!
        assert!(ed.undo().is_some()); // rect back at (0,0)->(4,4), tri v0 = Fixed
        ed.switch_floor(&f1_id);
        ed.select_presence(&pr_rect_f1_id, false);
        ed.apply_geometry_numeric(&rect_id, GeometryNumericEdit::RectW(3.0))
            .unwrap();
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Unlocked);
        assert!(ed.undo().is_some());
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Fixed);

        // Repeat with a manual override (Fixed and AxisX): manual lock must survive the entire sequence!
        ed.switch_floor(&f2_id);
        ed.set_vertex_lock(&tri_id, 0, VertexLock::Fixed);
        assert!(ed.project.footprint(&tri_id).unwrap().is_vertex_lock_manual(0));

        ed.switch_floor(&f1_id);
        ed.select_presence(&pr_rect_f1_id, false);
        ed.nudge_selection(-1.0, 0.0);

        ed.switch_floor(&f2_id);
        ed.select_presence(&pr_tri_id, false);
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Fixed);
        assert!(ed.project.footprint(&tri_id).unwrap().is_vertex_lock_manual(0));
        // Preview shows what Automatic WOULD infer (Unlocked), while stored manual lock stays Fixed!
        assert_eq!(ed.preview_auto_vertex_lock(&tri_id, 0), VertexLock::Unlocked);
        let manual_badge = ed
            .active_vertex_lock_badges()
            .into_iter()
            .find(|b| b.fp_id == tri_id && b.vertex_idx == 0)
            .unwrap();
        assert_eq!(manual_badge.lock, VertexLock::Fixed);
        assert!(manual_badge.is_manual);

        // Undo & Redo preserve the manual override throughout.
        assert!(ed.undo().is_some());
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Fixed);
        assert!(ed.project.footprint(&tri_id).unwrap().is_vertex_lock_manual(0));
        assert!(ed.redo().is_some());
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Fixed);
        assert!(ed.project.footprint(&tri_id).unwrap().is_vertex_lock_manual(0));
    }

    #[test]
    fn v070_check2_two_vertex_pair_fallback_and_drag_continuity() {
        use crate::geometry::{
            polygon_is_simple, signed_polygon_area, solve_polygon_area_lock,
            solve_polygon_area_lock_with_prev, PolygonAreaSolveStage, MIN_POLY_AREA,
        };
        use crate::model::VertexLock;

        // 1. Confirm the existing 15.5 m² pentagon case is solved in Stage 1 (SimultaneousGradient).
        let pent = vec![
            Vec2::new(0.0, 0.0),
            Vec2::new(4.0, 0.0),
            Vec2::new(4.0, 3.0),
            Vec2::new(2.0, 1.8),
            Vec2::new(0.0, 3.0),
        ];
        let pent_locks = vec![
            VertexLock::Fixed,
            VertexLock::Fixed,
            VertexLock::AxisX,
            VertexLock::AxisY,
            VertexLock::Fixed,
        ];
        let pent_res = solve_polygon_area_lock(&pent, &pent, &[false; 5], &pent_locks, 15.5, MIN_POLY_AREA);
        assert!(pent_res.exact);
        assert_eq!(pent_res.stage, PolygonAreaSolveStage::SimultaneousGradient);

        // 2. Concrete 22 m² 6-vertex polygon that demonstrably exercises Stage 3 pair fallback.
        let orig = vec![
            Vec2::new(0.0, 0.0), // A (dragged to (0, -s))
            Vec2::new(8.0, 0.0), // B (Fixed)
            Vec2::new(8.0, 2.0), // C (AxisY)
            Vec2::new(6.0, 2.0), // D (AxisX)
            Vec2::new(6.0, 3.0), // E (Fixed)
            Vec2::new(0.0, 3.0), // F (Fixed)
        ];
        let locks = vec![
            VertexLock::Unlocked,
            VertexLock::Fixed,
            VertexLock::AxisY,
            VertexLock::AxisX,
            VertexLock::Fixed,
            VertexLock::Fixed,
        ];
        assert!((signed_polygon_area(&orig).abs() - 22.0).abs() < 1e-9);

        // 2A. One-shot replay across s = 0..=1.000 m in 1 mm steps (both winding orders).
        for reversed in [false, true] {
            let mut poly0 = orig.clone();
            let mut lks = locks.clone();
            let a_idx = if reversed {
                poly0.reverse();
                lks.reverse();
                5
            } else {
                0
            };
            let orig_sign = signed_polygon_area(&poly0).signum();
            let mut pair_count = 0usize;
            for step in 0..=1000usize {
                let s = (step as f64) * 0.001;
                let mut proposed = poly0.clone();
                proposed[a_idx] = Vec2::new(0.0, -s);
                let mut fm = [false; 6];
                fm[a_idx] = true;
                let res = solve_polygon_area_lock(&poly0, &proposed, &fm, &lks, 22.0, MIN_POLY_AREA);
                assert!(res.exact, "one-shot reversed={reversed} step={step} failed: {:?}", res.failure_reason);
                assert!((signed_polygon_area(&res.pts) * orig_sign - 22.0).abs() <= AREA_EPS * 5.0);
                assert!(polygon_is_simple(&res.pts));
                if res.stage == PolygonAreaSolveStage::TwoVertexPairFallback {
                    pair_count += 1;
                }
            }
            assert_eq!(
                pair_count, 126,
                "expected exact 126 Stage 3 pair-fallback samples (s=0.875..=1.000) for reversed={reversed}"
            );
        }

        // 2B. Continuous solver transitions: forward (0 -> 1), backward (1 -> 0), and single large jump (0 -> 0.9 -> 0.8).
        for reversed in [false, true] {
            let mut poly0 = orig.clone();
            let mut lks = locks.clone();
            let (a_idx, c_idx, d_idx) = if reversed {
                poly0.reverse();
                lks.reverse();
                (5, 3, 2)
            } else {
                (0, 2, 3)
            };
            let mut fm = [false; 6];
            fm[a_idx] = true;

            // Forward s = 0 -> 1.000 in 1 mm steps
            let mut prev = poly0.clone();
            let mut max_fwd_jump = 0.0f64;
            let mut pair_steps = 0usize;
            for step in 0..=1000usize {
                let s = (step as f64) * 0.001;
                let mut proposed = poly0.clone();
                proposed[a_idx] = Vec2::new(0.0, -s);
                let res = solve_polygon_area_lock_with_prev(
                    &poly0,
                    &proposed,
                    Some(&prev),
                    &fm,
                    &lks,
                    22.0,
                    MIN_POLY_AREA,
                );
                assert!(res.exact, "fwd reversed={reversed} step={step} failed");
                assert!(polygon_is_simple(&res.pts));
                assert!((signed_polygon_area(&res.pts).abs() - 22.0).abs() <= AREA_EPS * 5.0);
                assert!((res.pts[c_idx].x - 8.0).abs() <= 1e-5);
                assert!((res.pts[d_idx].y - 2.0).abs() <= 1e-5);
                if res.stage == PolygonAreaSolveStage::TwoVertexPairFallback {
                    pair_steps += 1;
                }
                if step > 0 {
                    max_fwd_jump = max_fwd_jump
                        .max(res.pts[c_idx].dist(prev[c_idx]))
                        .max(res.pts[d_idx].dist(prev[d_idx]));
                }
                prev = res.pts;
            }
            assert_eq!(pair_steps, 126);
            assert!(
                max_fwd_jump < 0.005,
                "forward 0->1 (reversed={reversed}) should have < 5 mm max vertex jump, got {:.3} mm",
                max_fwd_jump * 1000.0
            );

            // Reverse s = 1.000 -> 0.000 in 1 mm steps in the same continuous gesture
            let mut max_rev_jump = 0.0f64;
            for step in (0..=999usize).rev() {
                let s = (step as f64) * 0.001;
                let mut proposed = poly0.clone();
                proposed[a_idx] = Vec2::new(0.0, -s);
                let res = solve_polygon_area_lock_with_prev(
                    &poly0,
                    &proposed,
                    Some(&prev),
                    &fm,
                    &lks,
                    22.0,
                    MIN_POLY_AREA,
                );
                assert!(res.exact, "rev reversed={reversed} step={step} failed");
                assert!(polygon_is_simple(&res.pts));
                assert!((signed_polygon_area(&res.pts).abs() - 22.0).abs() <= AREA_EPS * 5.0);
                max_rev_jump = max_rev_jump
                    .max(res.pts[c_idx].dist(prev[c_idx]))
                    .max(res.pts[d_idx].dist(prev[d_idx]));
                prev = res.pts;
            }
            assert!(
                max_rev_jump < 0.008,
                "reverse 1->0 (reversed={reversed}) should have < 8 mm max vertex jump, got {:.3} mm",
                max_rev_jump * 1000.0
            );

            // Single large pointer jump s = 0 -> 0.900 directly, then smooth reverse across 0.875 -> 0.874
            let mut prop900 = poly0.clone();
            prop900[a_idx] = Vec2::new(0.0, -0.900);
            let jump = solve_polygon_area_lock_with_prev(
                &poly0,
                &prop900,
                Some(&poly0),
                &fm,
                &lks,
                22.0,
                MIN_POLY_AREA,
            );
            assert!(jump.exact);
            assert_eq!(jump.stage, PolygonAreaSolveStage::TwoVertexPairFallback);
            // Large jump picks a well-proportioned wall (not a 1.78 mm sliver).
            assert!(jump.pts[c_idx].y > 0.05, "expected non-sliver BC wall on large jump, got C.y={}", jump.pts[c_idx].y);

            let mut prev_j = jump.pts;
            let mut max_post_jump = 0.0f64;
            for step in (800..=899usize).rev() {
                let s = (step as f64) * 0.001;
                let mut proposed = poly0.clone();
                proposed[a_idx] = Vec2::new(0.0, -s);
                let res = solve_polygon_area_lock_with_prev(
                    &poly0,
                    &proposed,
                    Some(&prev_j),
                    &fm,
                    &lks,
                    22.0,
                    MIN_POLY_AREA,
                );
                assert!(res.exact);
                max_post_jump = max_post_jump
                    .max(res.pts[c_idx].dist(prev_j[c_idx]))
                    .max(res.pts[d_idx].dist(prev_j[d_idx]));
                prev_j = res.pts;
            }
            assert!(
                max_post_jump < 0.005,
                "post-jump 0.9->0.8 (reversed={reversed}) should have < 5 mm max vertex jump, got {:.3} mm",
                max_post_jump * 1000.0
            );
        }

        // 2C. Full EditorState DragGesture::Resize test: release = 1 undo step, Esc = 0 undo steps!
        let mut proj = Project::new_empty("ContinuityEditorDrag");
        let mut poly_fp = Footprint::new("Poly22", ShapeGeometry::Poly { pts: orig.clone() });
        poly_fp.area_lock = true;
        poly_fp.area_target = Some(22.0);
        poly_fp.vertex_locks = locks.clone();
        poly_fp.vertex_locks_manual = vec![true; 6];
        let poly_id = poly_fp.id.clone();
        let pr = Presence::new(&poly_id, PresenceRole::Occupied);
        let pr_id = pr.id.clone();
        proj.footprints.push(poly_fp);
        proj.floors[0].rooms.push(pr);

        let mut ed = EditorState::open(proj);
        ed.select_presence(&pr_id, false);
        ed.enter_poly_vertex_edit(&poly_id);
        let settings = AppSettings {
            snap: false,
            ..AppSettings::default()
        };
        let vp = ed.viewport();

        // Start drag on vertex A = (0, 0), sweep s = 0 -> 1.000 m in 1 mm steps, then release!
        // Note: the first ~1.5 px (`~37.5 mm` at 40 px/m) is the click-vs-drag deadzone; once
        // the drag engages, every 1 mm pointer step (including across `0.874 -> 0.875`) must stay smooth!
        let (sx0, sy0) = vp.w2s(orig[0]);
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        let mut prev_pts = orig.clone();
        let mut drag_engaged = false;
        let mut max_editor_jump_fwd = 0.0f64;
        for step in 1..=1000usize {
            let s = (step as f64) * 0.001;
            let (sx, sy) = vp.w2s(Vec2::new(0.0, -s));
            ed.pointer_move(f64::from(sx), f64::from(sy), &settings);
            let cur = match &ed.project.footprint(&poly_id).unwrap().geometry {
                ShapeGeometry::Poly { pts } => pts.clone(),
                _ => unreachable!(),
            };
            assert!((signed_polygon_area(&cur).abs() - 22.0).abs() <= AREA_EPS * 5.0);
            if drag_engaged {
                max_editor_jump_fwd = max_editor_jump_fwd
                    .max(cur[2].dist(prev_pts[2]))
                    .max(cur[3].dist(prev_pts[3]));
            } else if cur != orig {
                drag_engaged = true;
            }
            prev_pts = cur;
        }
        assert!(drag_engaged, "EditorState drag must engage");
        assert!(
            max_editor_jump_fwd < 0.005,
            "EditorState 1000-step forward drag should stay < 5 mm per 1 mm step after engagement, got {:.3} mm",
            max_editor_jump_fwd * 1000.0
        );

        // Continue dragging backward 1.000 -> 0.500 (crossing 0.875 -> 0.874 in reverse) in the same gesture!
        let mut max_editor_jump_rev = 0.0f64;
        for step in (500..=999usize).rev() {
            let s = (step as f64) * 0.001;
            let (sx, sy) = vp.w2s(Vec2::new(0.0, -s));
            ed.pointer_move(f64::from(sx), f64::from(sy), &settings);
            let cur = match &ed.project.footprint(&poly_id).unwrap().geometry {
                ShapeGeometry::Poly { pts } => pts.clone(),
                _ => unreachable!(),
            };
            assert!((signed_polygon_area(&cur).abs() - 22.0).abs() <= AREA_EPS * 5.0);
            max_editor_jump_rev = max_editor_jump_rev
                .max(cur[2].dist(prev_pts[2]))
                .max(cur[3].dist(prev_pts[3]));
            prev_pts = cur;
        }
        assert!(
            max_editor_jump_rev < 0.008,
            "EditorState reverse drag across 0.875->0.874 should stay < 8 mm per 1 mm step, got {:.3} mm",
            max_editor_jump_rev * 1000.0
        );
        ed.pointer_up();
        assert_eq!(ed.history.undo_len(), 1, "Releasing continuous drag must create exactly 1 undo step");

        // Undo restores exact original polygon.
        assert!(ed.undo().is_some());
        assert_eq!(
            ed.project.footprint(&poly_id).unwrap().geometry,
            ShapeGeometry::Poly { pts: orig.clone() }
        );
        assert_eq!(ed.history.undo_len(), 0);

        // Start another drag across the 0.875 transition, then cancel with Esc -> 0 undo steps!
        ed.enter_poly_vertex_edit(&poly_id);
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        for step in [400usize, 874, 875, 950] {
            let s = (step as f64) * 0.001;
            let (sx, sy) = vp.w2s(Vec2::new(0.0, -s));
            ed.pointer_move(f64::from(sx), f64::from(sy), &settings);
        }
        ed.cancel_gesture();
        assert_eq!(ed.history.undo_len(), 0, "Esc cancel must leave 0 undo steps");
        assert_eq!(
            ed.project.footprint(&poly_id).unwrap().geometry,
            ShapeGeometry::Poly { pts: orig }
        );
    }

    #[test]
    fn v070_check3_undo_history_shares_immutable_media_and_roundtrips() {
        use crate::export::{render_pdf, render_png, render_svg, ExportOptions};
        use base64::Engine;

        // Build a valid 32x32 RGBA PNG encoded identically to `media_import.rs`.
        let (px_w, px_h) = (32u32, 32u32);
        let mut rgba = vec![0u8; (px_w as usize) * (px_h as usize) * 4];
        for y in 0..px_h {
            for x in 0..px_w {
                let idx = ((y * px_w + x) * 4) as usize;
                rgba[idx] = ((x * 7) % 255) as u8;
                rgba[idx + 1] = ((y * 7) % 255) as u8;
                rgba[idx + 2] = 180;
                rgba[idx + 3] = 255;
            }
        }
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, px_w, px_h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&rgba).unwrap();
        }
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);

        let mut proj = Project::new_empty("MediaHistoryShare");
        let f1_id = proj.floors[0].id.clone();
        let rect = Footprint::new(
            "Room 1",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let rect_id = rect.id.clone();
        let pr = Presence::new(&rect_id, PresenceRole::Occupied);
        let pr_id = pr.id.clone();
        proj.footprints.push(rect);
        proj.floor_mut(&f1_id).unwrap().rooms.push(pr);

        let mut ed = EditorState::open(proj);
        ed.begin_media_placement("plan.png".into(), png_b64.clone(), px_w, px_h);
        ed.commit_media_placement();
        let media_id = ed.project.floors[0].annotations[0].id.clone();
        let orig_shared = match &ed.project.floors[0].annotations[0].kind {
            AnnotationKind::Media { png_base64, .. } => png_base64.clone(),
            _ => unreachable!(),
        };

        // Run 100 committed room nudges to saturate the full undo stack.
        ed.history.clear();
        ed.select_presence(&pr_id, false);
        for _ in 0..100 {
            ed.nudge_selection(0.1, 0.0);
        }
        assert_eq!(ed.history.undo_len(), 100);

        // Undo through snapshots and Redo back: every snapshot shares the exact same Arc allocation!
        for _ in 0..10 {
            assert!(ed.undo().is_some());
            let cur_shared = match &ed.project.floors[0].annotations[0].kind {
                AnnotationKind::Media { png_base64, .. } => png_base64,
                _ => unreachable!(),
            };
            assert!(
                orig_shared.ptr_eq(cur_shared),
                "Undo snapshot must share immutable media payload without cloning"
            );
        }
        for _ in 0..10 {
            assert!(ed.redo().is_some());
            let cur_shared = match &ed.project.floors[0].annotations[0].kind {
                AnnotationKind::Media { png_base64, .. } => png_base64,
                _ => unreachable!(),
            };
            assert!(
                orig_shared.ptr_eq(cur_shared),
                "Redo snapshot must share immutable media payload without cloning"
            );
        }

        // Delete media annotation -> Undo must restore it intact and still sharing the same allocation!
        ed.select_annotation(&media_id);
        assert!(ed.delete_selected_annotation().is_some());
        assert!(ed.project.floors[0].annotations.is_empty());
        assert!(ed.undo().is_some());
        assert_eq!(ed.project.floors[0].annotations.len(), 1);
        let restored_shared = match &ed.project.floors[0].annotations[0].kind {
            AnnotationKind::Media { png_base64, .. } => png_base64,
            _ => unreachable!(),
        };
        assert!(orig_shared.ptr_eq(restored_shared));
        assert_eq!(restored_shared.as_str(), png_b64.as_str());

        // Portable JSON save & reopen round-trip keeps plain string `"png_base64": "..."` schema!
        let json = serde_json::to_string(&ed.project).unwrap();
        assert!(
            json.contains(&format!("\"png_base64\":\"{png_b64}\"")),
            "Serialized JSON must preserve plain string png_base64 wire format"
        );
        let reopened: Project = serde_json::from_str(&json).unwrap();
        reopened.validate().unwrap();
        assert_eq!(reopened, ed.project);

        // SVG, PDF, and PNG exports all succeed with the shared media payload intact!
        let settings = AppSettings::default();
        let opts = ExportOptions::default();
        let svg = render_svg(&reopened, &f1_id, &settings, &opts).unwrap();
        assert!(svg.contains(&format!("data:image/png;base64,{png_b64}")));
        let pdf = render_pdf(&reopened, &f1_id, &settings, &opts).unwrap();
        assert!(pdf.starts_with(b"%PDF-1.4"));
        assert!(pdf.windows(7).any(|w| w == b"/Image "));
        let png_out = render_png(&reopened, &f1_id, &settings, &opts).unwrap();
        assert!(png_out.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[test]
    fn area_locked_glued_wall_vertex_slides_smoothly_when_other_endpoint_is_unlocked() {
        use crate::model::{VertexLock, WallRef};

        // Reproduces exact Room 80 (area-locked triangle) + Room 76 (glued rect) scenario:
        // - Top apex is Fixed; bottom-left is Unlocked (extends past rect); bottom-right sits on
        //   rect's top edge (auto-inferred AxisX); bottom edge (edge 0: v0 -> v1) is glued to rect's
        //   North wall (edge 0).
        let mut proj = Project::new_empty("GluedAxisVertexDrag");
        let rect = Footprint::new(
            "Room 76",
            ShapeGeometry::Rect {
                x: 20.0,
                y: 23.5,
                w: 52.17,
                h: 37.39,
                rotation: 0.0,
            },
        );
        let mut tri = Footprint::new(
            "Room 80",
            ShapeGeometry::Tri {
                v: [
                    Vec2::new(0.0, 23.5),   // v0: bottom-left (Unlocked)
                    Vec2::new(39.03, 23.5), // v1: bottom-right (AxisX on rect's top wall)
                    Vec2::new(6.0, 0.0),    // v2: top apex (Fixed)
                ],
            },
        );
        let target_area = tri.geometry.area();
        tri.area_lock = true;
        tri.area_target = Some(target_area);
        let (rect_id, tri_id) = (rect.id.clone(), tri.id.clone());
        let pr_rect = Presence::new(&rect_id, PresenceRole::Occupied);
        let pr_tri = Presence::new(&tri_id, PresenceRole::Occupied);
        let pr_tri_id = pr_tri.id.clone();
        proj.footprints.extend([rect, tri]);
        proj.floors[0].rooms.extend([pr_rect, pr_tri]);

        let mut ed = EditorState::open(proj);
        ed.glue_walls(
            WallRef {
                fp_id: tri_id.clone(),
                edge_index: 0,
            },
            WallRef {
                fp_id: rect_id.clone(),
                edge_index: 0,
            },
        )
        .unwrap();
        // Set top apex to manual Fixed; bottom-left is auto Unlocked, bottom-right is auto AxisX.
        ed.set_vertex_lock(&tri_id, 2, VertexLock::Fixed);
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(0), VertexLock::Unlocked);
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(1), VertexLock::AxisX);
        assert_eq!(ed.project.footprint(&tri_id).unwrap().vertex_lock(2), VertexLock::Fixed);

        let settings = AppSettings {
            snap: false,
            ..AppSettings::default()
        };
        ed.select_presence(&pr_tri_id, false);
        let vp = ed.viewport();

        // 1. Drag bottom-right vertex (AxisX) to the RIGHT by +8 m along the glued wall.
        let (sx0, sy0) = vp.w2s(Vec2::new(39.03, 23.5));
        let (sx_right, sy_right) = vp.w2s(Vec2::new(47.03, 23.5));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx_right), f64::from(sy_right), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "dragging AxisX vertex on glued wall should succeed without glue conflict, got {:?}",
            ed.glue_drag_warning
        );
        let v_after_right = match ed.project.footprint(&tri_id).unwrap().geometry {
            ShapeGeometry::Tri { v } => v,
            _ => unreachable!(),
        };
        assert!((v_after_right[1].x - 47.03).abs() < 1e-2, "v1 should move to x=47.03, got {:?}", v_after_right[1]);
        assert!((v_after_right[1].y - 23.5).abs() < 1e-4, "v1 must stay on glued wall y=23.5");
        assert!((v_after_right[0].x - 8.0).abs() < 1e-2, "v0 must slide horizontally +8m to x=8.0, got {:?}", v_after_right[0]);
        assert!((v_after_right[0].y - 23.5).abs() < 1e-4, "v0 must stay on glued wall y=23.5");
        assert!(v_after_right[2].dist(Vec2::new(6.0, 0.0)) < 1e-6, "Fixed apex must not move");
        assert!((ed.project.footprint(&tri_id).unwrap().geometry.area() - target_area).abs() <= AREA_EPS * 5.0);

        // 2. Continue dragging bottom-right vertex far LEFT past v0's pre-drag x=0 -> still slides cleanly!
        let (sx_far_left, sy_far_left) = vp.w2s(Vec2::new(-5.0, 23.5));
        ed.pointer_move(f64::from(sx_far_left), f64::from(sy_far_left), &settings);
        assert!(ed.glue_drag_warning.is_none());
        let v_after_left = match ed.project.footprint(&tri_id).unwrap().geometry {
            ShapeGeometry::Tri { v } => v,
            _ => unreachable!(),
        };
        assert!((v_after_left[1].x - (-5.0)).abs() < 1e-2);
        assert!((v_after_left[0].x - (-44.03)).abs() < 1e-2);
        assert!((v_after_left[0].y - 23.5).abs() < 1e-4);
        assert!((ed.project.footprint(&tri_id).unwrap().geometry.area() - target_area).abs() <= AREA_EPS * 5.0);
        ed.pointer_up();

        // 3. Numeric TriVertex X edit on glued vertex also preserves area and glued wall collinearity!
        ed.undo();
        ed.apply_geometry_numeric(
            &tri_id,
            GeometryNumericEdit::TriVertex {
                index: 1,
                x: Some(45.03),
                y: None,
            },
        )
        .unwrap();
        let v_num = match ed.project.footprint(&tri_id).unwrap().geometry {
            ShapeGeometry::Tri { v } => v,
            _ => unreachable!(),
        };
        assert!((v_num[1].x - 45.03).abs() < 1e-4);
        assert!((v_num[0].x - 6.0).abs() < 1e-4);
        assert!((v_num[0].y - 23.5).abs() < 1e-4);
        assert!((ed.project.footprint(&tri_id).unwrap().geometry.area() - target_area).abs() <= AREA_EPS * 5.0);

        // 4. Locking bottom-left Fixed removes all compensating DOF -> drag properly warns and refuses.
        ed.undo();
        ed.set_vertex_lock(&tri_id, 0, VertexLock::Fixed);
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx_right), f64::from(sy_right), &settings);
        assert!(
            ed.glue_drag_warning.is_some(),
            "when all other vertices are Fixed, dragging glued vertex must warn"
        );
        ed.cancel_gesture();

        // 5. Same fix works on an area-locked Free-Draw (`Poly`) room glued on its bottom wall!
        let mut poly_proj = Project::new_empty("GluedPolyAxisVertexDrag");
        let p_rect = Footprint::new(
            "BaseRect",
            ShapeGeometry::Rect {
                x: 4.0,
                y: 4.0,
                w: 8.0,
                h: 4.0,
                rotation: 0.0,
            },
        );
        let mut poly = Footprint::new(
            "GluedPoly",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(0.0, 4.0), // v0: bottom-left (Unlocked)
                    Vec2::new(8.0, 4.0), // v1: bottom-right (AxisX on rect top)
                    Vec2::new(7.0, 0.0), // v2: top-right (Fixed)
                    Vec2::new(1.0, 0.0), // v3: top-left (Fixed)
                ],
            },
        );
        let poly_target = poly.geometry.area();
        poly.area_lock = true;
        poly.area_target = Some(poly_target);
        let (pr_id_r, poly_id) = (p_rect.id.clone(), poly.id.clone());
        let pr_r = Presence::new(&pr_id_r, PresenceRole::Occupied);
        let pr_p = Presence::new(&poly_id, PresenceRole::Occupied);
        let pr_p_id = pr_p.id.clone();
        poly_proj.footprints.extend([p_rect, poly]);
        poly_proj.floors[0].rooms.extend([pr_r, pr_p]);

        let mut ped = EditorState::open(poly_proj);
        ped.glue_walls(
            WallRef {
                fp_id: poly_id.clone(),
                edge_index: 0,
            },
            WallRef {
                fp_id: pr_id_r.clone(),
                edge_index: 0,
            },
        )
        .unwrap();
        ped.set_vertex_lock(&poly_id, 2, VertexLock::Fixed);
        ped.set_vertex_lock(&poly_id, 3, VertexLock::Fixed);
        ped.select_presence(&pr_p_id, false);
        ped.enter_poly_vertex_edit(&poly_id);
        let pvp = ped.viewport();
        let (psx0, psy0) = pvp.w2s(Vec2::new(8.0, 4.0));
        let (psx1, psy1) = pvp.w2s(Vec2::new(10.0, 4.0));
        ped.pointer_down(f64::from(psx0), f64::from(psy0), false, false, &settings);
        ped.pointer_move(f64::from(psx1), f64::from(psy1), &settings);
        assert!(
            ped.glue_drag_warning.is_none(),
            "Free-Draw glued AxisX vertex drag should succeed cleanly, got {:?}",
            ped.glue_drag_warning
        );
        let p_after = match &ped.project.footprint(&poly_id).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert!((p_after[1].x - 10.0).abs() < 1e-2);
        assert!((p_after[1].y - 4.0).abs() < 1e-4);
        assert!((p_after[0].x - 2.0).abs() < 1e-2);
        assert!((p_after[0].y - 4.0).abs() < 1e-4);
        assert!((ped.project.footprint(&poly_id).unwrap().geometry.area() - poly_target).abs() <= AREA_EPS * 5.0);
        ped.pointer_up();
    }

    #[test]
    fn multi_glued_area_locked_polygon_drags_all_glued_walls_with_unlocked_protruding_vertex() {
        use crate::model::{VertexLock, WallRef};

        // Reproduces the exact Room 83 + Room 84 + Room 85 8-vertex multi-glued layout:
        // - Room 83 (top-left rect): (0, 0) -> (20, 15.71)
        // - Room 84 (bottom-right rect): (20, 18.5) -> (42.5, 29.58)
        // - Room 85 (8-vertex area-locked polygon wrapping Room 83 & Room 84):
        //   v0=(20,0) [Fixed], v1=(42,0.5) [Unlocked], v2=(42.3,18.5) [Fixed],
        //   v3=(20,18.5) [Fixed], v4=(20,31.0) [Unlocked! protrudes below Room 84],
        //   v5=(0.5,29.5) [Unlocked], v6=(0,15.71) [Fixed], v7=(20,15.71) [Fixed]
        // - 5 wall glues:
        //   1) Room 85 edge 7 (v7->v0) <-> Room 83 East (edge 1)
        //   2) Room 85 edge 6 (v6->v7) <-> Room 83 South (edge 2)
        //   3) Room 85 edge 2 (v2->v3) <-> Room 84 North (edge 0)
        //   4) Room 85 edge 3 (v3->v4) <-> Room 84 West (edge 3)
        //   5) Room 83 East (edge 1)   <-> Room 84 West (edge 3)  (collinear separated vertical plane!)
        let mut proj = Project::new_empty("Room85MultiGlue");
        let r83 = Footprint::new(
            "Room 83",
            ShapeGeometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 20.0,
                h: 15.71,
                rotation: 0.0,
            },
        );
        let r84 = Footprint::new(
            "Room 84",
            ShapeGeometry::Rect {
                x: 20.0,
                y: 18.5,
                w: 22.5,
                h: 11.08,
                rotation: 0.0,
            },
        );
        let mut r85 = Footprint::new(
            "Room 85",
            ShapeGeometry::Poly {
                pts: vec![
                    Vec2::new(20.0, 0.0),   // v0
                    Vec2::new(42.0, 0.5),   // v1 (Unlocked)
                    Vec2::new(42.3, 18.5),  // v2
                    Vec2::new(20.0, 18.5),  // v3
                    Vec2::new(20.0, 31.0),  // v4 (Unlocked — protrudes below Room 84 SW!)
                    Vec2::new(0.5, 29.5),   // v5 (Unlocked)
                    Vec2::new(0.0, 15.71),  // v6
                    Vec2::new(20.0, 15.71), // v7
                ],
            },
        );
        let target_area = r85.geometry.area();
        r85.area_lock = true;
        r85.area_target = Some(target_area);
        let (id83, id84, id85) = (r83.id.clone(), r84.id.clone(), r85.id.clone());
        let pr83 = Presence::new(&id83, PresenceRole::Occupied);
        let pr84 = Presence::new(&id84, PresenceRole::Occupied);
        let pr85 = Presence::new(&id85, PresenceRole::Occupied);
        let pr84_id = pr84.id.clone();
        proj.footprints.extend([r83, r84, r85]);
        proj.floors[0].rooms.extend([pr83, pr84, pr85]);

        let mut ed = EditorState::open(proj);
        ed.glue_walls(
            WallRef { fp_id: id85.clone(), edge_index: 7 },
            WallRef { fp_id: id83.clone(), edge_index: 1 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id85.clone(), edge_index: 6 },
            WallRef { fp_id: id83.clone(), edge_index: 2 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id85.clone(), edge_index: 2 },
            WallRef { fp_id: id84.clone(), edge_index: 0 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id85.clone(), edge_index: 3 },
            WallRef { fp_id: id84.clone(), edge_index: 3 },
        )
        .unwrap();
        ed.glue_walls(
            WallRef { fp_id: id83.clone(), edge_index: 1 },
            WallRef { fp_id: id84.clone(), edge_index: 3 },
        )
        .unwrap();

        // Confirm v4 (bottom-middle) is genuinely Unlocked while v0,v2,v3,v6,v7 are Fixed.
        ed.set_vertex_lock(&id85, 2, VertexLock::Fixed);
        assert_eq!(ed.project.footprint(&id85).unwrap().vertex_lock(4), VertexLock::Unlocked);
        assert_eq!(ed.project.footprint(&id85).unwrap().vertex_lock(1), VertexLock::Unlocked);
        assert_eq!(ed.project.footprint(&id85).unwrap().vertex_lock(5), VertexLock::Unlocked);

        let settings = AppSettings {
            snap: false,
            ..AppSettings::default()
        };
        let vp = ed.viewport();

        // 1. Direct GlueWallDrag on Room 84 North <-> Room 85 horizontal seam (y=18.5 -> y=24.5):
        //    must succeed even with v4 Unlocked, keeping v4 strictly on x=20.0!
        let (sx_seam, sy_seam) = vp.w2s(Vec2::new(31.0, 18.5));
        let (sx_drag, sy_drag) = vp.w2s(Vec2::new(31.0, 24.5));
        ed.pointer_down(f64::from(sx_seam), f64::from(sy_seam), false, false, &settings);
        ed.pointer_move(f64::from(sx_drag), f64::from(sy_drag), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "GlueWallDrag on Room 84<->Room 85 horizontal wall must succeed with v4 Unlocked, got {:?}",
            ed.glue_drag_warning
        );
        let pts_h = match &ed.project.footprint(&id85).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert!((pts_h[2].y - 24.5).abs() < 0.05 && (pts_h[3].y - 24.5).abs() < 0.05);
        assert!((pts_h[4].x - 20.0).abs() < 1e-4, "v4 must stay strictly on glued vertical wall x=20, got {:?}", pts_h[4]);
        assert!((ed.project.footprint(&id85).unwrap().geometry.area() - target_area).abs() <= AREA_EPS * 5.0);
        ed.pointer_up();

        // 2. Undo, then drag the shared multi-collinear VERTICAL glued plane (Room 83 East +
        //    Room 85 edges 7 & 3 + Room 84 West) from x=20.0 -> x=23.0 with v4 still Unlocked!
        assert!(ed.undo().is_some());
        let (sx_vseam, sy_vseam) = vp.w2s(Vec2::new(20.0, 8.0));
        let (sx_vdrag, sy_vdrag) = vp.w2s(Vec2::new(23.0, 8.0));
        ed.pointer_down(f64::from(sx_vseam), f64::from(sy_vseam), false, false, &settings);
        ed.pointer_move(f64::from(sx_vdrag), f64::from(sy_vdrag), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "GlueWallDrag on collinear vertical plane (2 edges on Room 85) must succeed, got {:?}",
            ed.glue_drag_warning
        );
        let pts_v = match &ed.project.footprint(&id85).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        for &vi in &[0usize, 7, 3, 4] {
            assert!(
                (pts_v[vi].x - 23.0).abs() < 0.05,
                "vertical plane vertex v{vi} should move to x=23.0, got {:?}",
                pts_v[vi]
            );
        }
        assert!((pts_v[6].y - 15.71).abs() < 1e-4 && (pts_v[7].y - 15.71).abs() < 1e-4);
        assert!((pts_v[2].y - 18.5).abs() < 1e-4 && (pts_v[3].y - 18.5).abs() < 1e-4);
        assert!((ed.project.footprint(&id85).unwrap().geometry.area() - target_area).abs() <= AREA_EPS * 5.0);
        ed.pointer_up();

        // 3. Undo, then select Room 84 and drag its North handle directly via Resize -> propagates
        //    through solve_coupled_wall_plane cleanly with v4 still Unlocked!
        assert!(ed.undo().is_some());
        ed.select_presence(&pr84_id, false);
        let (sx_n, sy_n) = vp.w2s(Vec2::new(31.25, 18.5));
        let (sx_n2, sy_n2) = vp.w2s(Vec2::new(31.25, 22.5));
        ed.pointer_down(f64::from(sx_n), f64::from(sy_n), false, false, &settings);
        ed.pointer_move(f64::from(sx_n2), f64::from(sy_n2), &settings);
        assert!(
            ed.glue_drag_warning.is_none(),
            "Resizing Room 84 North handle coupled to Room 85 must succeed with v4 Unlocked, got {:?}",
            ed.glue_drag_warning
        );
        let pts_r = match &ed.project.footprint(&id85).unwrap().geometry {
            ShapeGeometry::Poly { pts } => pts.clone(),
            _ => unreachable!(),
        };
        assert!((pts_r[4].x - 20.0).abs() < 1e-4);
        assert!((ed.project.footprint(&id85).unwrap().geometry.area() - target_area).abs() <= AREA_EPS * 5.0);
        ed.pointer_up();
    }

    #[test]
    #[ignore]
    fn write_edge_case_showcase_projects_to_local_store() {
        use crate::model::edge_case_showcase_projects;
        let store = LocalStore::default_location();
        for proj in edge_case_showcase_projects() {
            proj.validate().unwrap();
            store.save_project(&proj).unwrap();
        }
    }
}
