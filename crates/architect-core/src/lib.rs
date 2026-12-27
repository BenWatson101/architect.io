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
        demo_projects, AppSettings, Floor, Footprint, Presence, PresenceRole, Project,
        ShapeGeometry, ShapeKind, Vec2,
    };
    use crate::snap::SnapContext;
    use crate::storage::LocalStore;
    use crate::units::{format_area, format_length, parse_area, parse_length, UnitSystem};

    #[test]
    fn inv1_rect_area_lock_exact_and_min_clamp_drift() {
        let g0 = ShapeGeometry::Rect {
            x: 0.0,
            y: 0.0,
            w: 4.0,
            h: 3.0,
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
    fn inv1_triangle_vertex_slides_parallel_to_opposite_edge_under_lock() {
        let g0 = ShapeGeometry::Tri {
            v: [
                Vec2::new(0.0, 0.0),
                Vec2::new(6.0, 0.0),
                Vec2::new(2.0, 4.0),
            ],
        };
        let target = g0.area(); // 12.0
        let mut no_snap = NoSnap;
        let res = ShapeGeometry::drag_handle(
            &g0,
            HandleId::Vertex(2),
            Vec2::new(9.0, 10.0),
            Vec2::new(2.0, 4.0),
            true,
            target,
            &mut no_snap,
        );
        assert!(!res.rejected);
        assert!(res.drift.is_none());
        assert!((res.geometry.area() - target).abs() < AREA_EPS);
        if let ShapeGeometry::Tri { v } = res.geometry {
            assert!((v[2].x - 9.0).abs() < 1e-9);
            assert!((v[2].y - 4.0).abs() < 1e-9);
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
            },
        );
        let fp_b = Footprint::new(
            "B",
            ShapeGeometry::Rect {
                x: 5.0,
                y: 0.0,
                w: 2.0,
                h: 2.0,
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
        let a = Footprint::new("A", ShapeGeometry::Rect { x: 0.0, y: 0.0, w: 3.0, h: 3.0 });
        let b = Footprint::new("B", ShapeGeometry::Rect { x: 1.0, y: 1.0, w: 3.0, h: 3.0 });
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
        let mut a = Footprint::new("A", ShapeGeometry::Rect { x: 1.0, y: 1.0, w: 3.0, h: 2.0 });
        a.category_id = Some(cat_id.clone());
        let mut b = Footprint::new("B", ShapeGeometry::Rect { x: 6.0, y: 1.0, w: 2.0, h: 2.0 });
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
            png_scale: PngScale::X1,
        };
        let svg = render_svg(hillside, ground_id, &settings, &svg_opts).unwrap();
        assert!(svg.starts_with("<?xml"));
        assert!(svg.contains("<svg "));
        assert!(svg.contains("Hillside Residence"));
        assert!(svg.contains("Living room"));
        assert!(!svg.contains("LOCK 12.90"));

        // Opt-in lock badge toggle works when explicitly enabled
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
        assert!(svg_with_locks.contains("LOCK 12.90"));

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
}
