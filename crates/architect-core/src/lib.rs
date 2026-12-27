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
    use crate::units::{format_area, format_length, parse_area, parse_length, UnitSystem};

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
        assert!(svg_with_locks.contains(r##"font-weight="700" fill="#2F6B4F">12.90"##));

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

        // 5. Area lock is out of scope on free-draw rooms, and dims readout omits point count & perimeter!
        assert!(!poly_fp.geometry.supports_area_lock());
        let poly_dims = poly_fp.geometry.dims_readout(UnitSystem::Meters);
        assert!(
            poly_dims.is_empty(),
            "Free-draw room label should omit point count and perimeter, got: {poly_dims}"
        );
        let lock_warn = ed.toggle_area_lock(&poly_fp.id, true);
        assert!(lock_warn.is_some());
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

        // 1. Line with Google-Slides-style Start=Dot and End=FilledArrow, NO snapping!
        ed.set_tool(Tool::AnnotLine);
        ed.annot_config.color = "#2563EB".into();
        ed.annot_config.start_arrow = ArrowEnd::Dot;
        ed.annot_config.end_arrow = ArrowEnd::FilledArrow;
        let (sx0, sy0) = ed.viewport().w2s(Vec2::new(2.13, 2.27));
        let (sx1, sy1) = ed.viewport().w2s(Vec2::new(4.87, 3.63));
        ed.pointer_down(f64::from(sx0), f64::from(sy0), false, false, &settings);
        ed.pointer_move(f64::from(sx1), f64::from(sy1), &settings);
        ed.pointer_up();

        let line = &ed.project.floor(&f0_id).unwrap().annotations[0];
        if let AnnotationKind::Line {
            start,
            end,
            start_arrow,
            end_arrow,
            ..
        } = line.kind
        {
            assert!((start.x - 2.13).abs() < 1e-4, "Annotations must not snap!");
            assert!((end.y - 3.63).abs() < 1e-4, "Annotations must not snap!");
            assert_eq!(start_arrow, ArrowEnd::Dot);
            assert_eq!(end_arrow, ArrowEnd::FilledArrow);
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

        // 1. Default: Label, Dims, and Area all visible
        let svg_all = render_svg(&ed.project, &f0_id, &settings, &svg_opts).unwrap();
        assert!(svg_all.contains(">Kitchen<"));
        assert!(svg_all.contains(">5.00 m × 4.00 m<"));
        assert!(svg_all.contains(">20.00 m²<"));

        // 2. Hide Dims ONLY -> Label and Area remain visible!
        ed.set_footprint_annotations(&fp_id, None, Some(false), None);
        let svg_no_dims = render_svg(&ed.project, &f0_id, &settings, &svg_opts).unwrap();
        assert!(svg_no_dims.contains(">Kitchen<"));
        assert!(!svg_no_dims.contains("5.00 m × 4.00 m"));
        assert!(svg_no_dims.contains(">20.00 m²<"));
        let pdf_no_dims = String::from_utf8_lossy(
            &render_pdf(&ed.project, &f0_id, &settings, &pdf_opts).unwrap(),
        )
        .into_owned();
        assert!(pdf_no_dims.contains("(Kitchen)"));
        assert!(!pdf_no_dims.contains("5.00 m"));
        assert!(pdf_no_dims.contains("20.00 m"));

        // 3. Hide Label too -> ONLY Area visible!
        ed.set_footprint_annotations(&fp_id, Some(false), None, None);
        let svg_area_only = render_svg(&ed.project, &f0_id, &settings, &svg_opts).unwrap();
        assert!(!svg_area_only.contains(">Kitchen<"));
        assert!(!svg_area_only.contains("5.00 m × 4.00 m"));
        assert!(svg_area_only.contains(">20.00 m²<"));

        // 4. Show Dims, hide Area -> ONLY Dims visible!
        ed.set_footprint_annotations(&fp_id, Some(false), Some(true), Some(false));
        let svg_dims_only = render_svg(&ed.project, &f0_id, &settings, &svg_opts).unwrap();
        assert!(!svg_dims_only.contains(">Kitchen<"));
        assert!(svg_dims_only.contains(">5.00 m × 4.00 m<"));
        assert!(!svg_dims_only.contains("20.00 m²"));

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
        assert!(!svg_area_only.contains("5.00 m × 4.00 m"));
        assert!(svg_area_only.contains(">20.00 m²<"));

        // 3. Global Dims ON + Area OFF -> dims shown, area hidden!
        settings.show_dims = true;
        settings.show_area = false;
        let svg_dims_only = render_svg(&proj, &f0_id, &settings, &opts_svg).unwrap();
        assert!(svg_dims_only.contains(">5.00 m × 4.00 m<"));
        assert!(!svg_dims_only.contains("20.00 m²"));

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
    fn autocad_directional_box_selection_left_to_right_window_vs_right_to_left_crossing() {
        let mut proj = Project::new_empty("AutoCadMarqueeTest");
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
}
