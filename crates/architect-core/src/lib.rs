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

        // 4. Glue Room B's North wall to Room C's South wall -> now Room B is area-locked WITH an orthogonal
        //    glued wall, so dragging Room A <-> Room B wall MUST block immediately with locked-area warning!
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
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|m| m.contains("Locked area") && m.contains("Room B")),
            "Expected locked-area warning when orthogonal wall is glued, got {:?}",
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
        assert_eq!(loaded[0].glues.len(), 2);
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

        // 1. Select Room 22 and drag its UNGLUED East handle outward by +2.0 m!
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
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|w| w.contains("Locked area") && w.contains("Room 22")),
            "Expected locked-area glue conflict warning when dragging East handle, got {:?}",
            ed.glue_drag_warning
        );
        // Geometry MUST NOT have detached from Room 23 or Room 18!
        assert_eq!(ed.project.footprint(&id22).unwrap().geometry, orig22);
        assert_eq!(ed.project.footprint(&id23).unwrap().geometry, orig23);
        assert_eq!(ed.project.footprint(&id18).unwrap().geometry, orig18);
        ed.pointer_up();

        // 2. Drag Room 22's UNGLUED South handle downward -> MUST also block with warning!
        let h_s = ed
            .active_handles()
            .into_iter()
            .find(|h| h.id == HandleId::S)
            .unwrap();
        let (sx, sy) = ed.viewport().w2s(h_s.pos);
        let (tx, ty) = ed.viewport().w2s(Vec2::new(h_s.pos.x, h_s.pos.y + 1.5));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|w| w.contains("Locked area") && w.contains("Room 22")),
            "Expected locked-area glue conflict warning when dragging South handle, got {:?}",
            ed.glue_drag_warning
        );
        assert_eq!(ed.project.footprint(&id22).unwrap().geometry, orig22);
        ed.pointer_up();

        // 3. Drag Room 22's glued North and West handles -> MUST also block with warning!
        for hid in [HandleId::N, HandleId::W] {
            let h = ed
                .active_handles()
                .into_iter()
                .find(|h| h.id == hid)
                .unwrap();
            let (sx, sy) = ed.viewport().w2s(h.pos);
            let (tx, ty) = ed.viewport().w2s(Vec2::new(h.pos.x - 1.0, h.pos.y - 1.0));
            ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
            ed.pointer_move(f64::from(tx), f64::from(ty), &settings);
            assert!(
                ed.glue_drag_warning
                    .as_deref()
                    .is_some_and(|w| w.contains("Locked area") && w.contains("Room 22")),
                "Expected warning dragging {hid:?}, got {:?}",
                ed.glue_drag_warning
            );
            assert_eq!(ed.project.footprint(&id22).unwrap().geometry, orig22);
            ed.pointer_up();
        }

        // 4. Inspector numeric edits cannot break glued walls!
        //    - Room 23 is glued on South (which `scale_to_area` moves) -> MUST reject!
        //    - Room 22 is glued on West (which `RectX` moves) -> MUST reject!
        //    - Room 18 is glued on East (which `RectW` moves) -> MUST reject!
        assert!(ed.set_area_target(&id23, 24.0).is_err());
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

        // Now area-lock Triangle and drag vertex 0 along the rail -> MUST block with locked-area warning!
        ed.toggle_area_lock(&id_tri, true);
        let (tx_along, ty_along) = ed.viewport().w2s(Vec2::new(hv0.pos.x - 1.5, hv0.pos.y - 0.8));
        ed.pointer_down(f64::from(sx), f64::from(sy), false, false, &settings);
        ed.pointer_move(f64::from(tx_along), f64::from(ty_along), &settings);
        assert!(
            ed.glue_drag_warning
                .as_deref()
                .is_some_and(|w| w.contains("Locked area") && w.contains("Tri Wing")),
            "Expected locked-area conflict on glued triangle vertex, got {:?}",
            ed.glue_drag_warning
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
        //    (off-screen room's y=2.5 line, bottom at 4.54 clear of on-screen y=4.0!) -> does NOT snap;
        //    drag near y = 1.04 (on-screen room's y=1.0 line) -> DOES snap!
        ed.viewport_mut().pan_x = 0.0;
        ed.viewport_mut().pan_y = 0.0;
        let settings = AppSettings {
            snap: true,
            grid: false,
            ..AppSettings::default()
        };
        ed.select_presence(&pr_mover_id, false);
        let (mx0, my0) = ed.viewport().w2s(Vec2::new(9.0, 9.0));
        // Move Mover top edge (orig y=8) to y = 2.54 -> delta_y = -5.46 (pointer at y = 3.54)
        let (mx1, my1) = ed.viewport().w2s(Vec2::new(9.0, 3.54));
        ed.pointer_down(f64::from(mx0), f64::from(my0), false, false, &settings);
        ed.pointer_move(f64::from(mx1), f64::from(my1), &settings);
        assert!(
            ed.active_snaps.is_empty(),
            "Mover should NOT snap to off-screen room's y=2.5 line, got {:?}",
            ed.active_snaps
        );
        // Now move Mover top edge to y = 1.04 (on-screen room's y=1 line!) -> delta_y = -6.96
        let (mx2, my2) = ed.viewport().w2s(Vec2::new(9.0, 2.04));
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
    fn copy_paste_rooms_and_annotations_revit_outline_and_snapping() {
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
                start: Vec2::new(1.0, 10.0),
                end: Vec2::new(3.0, 12.0),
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
    fn multiline_text_leader_spacing_revit_attachment_and_legacy_compat() {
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

        // Update leader spacing & Revit vertical attachment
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
        let (hw, hh, _, dy_top) = multiline_text_metrics(
            "Line 1\nSecond wider line\nLine 3",
            14.0,
            0.62,
            LeaderTextAttachment::Top,
        );
        let (_, _, _, dy_mid) = multiline_text_metrics(
            "Line 1\nSecond wider line\nLine 3",
            14.0,
            0.62,
            LeaderTextAttachment::Middle,
        );
        let (_, _, _, dy_bot) = multiline_text_metrics(
            "Line 1\nSecond wider line\nLine 3",
            14.0,
            0.62,
            LeaderTextAttachment::Bottom,
        );
        let (start_top_6, el_top_6, _) =
            compute_leader_elbow_box(text_center, hw, hh, dy_top, tip, 16.0, 6.0);
        let (start_top_24, el_top_24, _) =
            compute_leader_elbow_box(text_center, hw, hh, dy_top, tip, 16.0, 24.0);
        let (start_mid, _, _) =
            compute_leader_elbow_box(text_center, hw, hh, dy_mid, tip, 16.0, 6.0);
        let (start_bot, _, _) =
            compute_leader_elbow_box(text_center, hw, hh, dy_bot, tip, 16.0, 6.0);
        assert!(
            start_top_24.0 < start_top_6.0 - 15.0 && el_top_24.unwrap().0 < el_top_6.unwrap().0 - 15.0,
            "Larger leader spacing (24px vs 6px) must pull start & elbow further away from text box"
        );
        assert!(
            start_top_6.1 < start_mid.1 && start_mid.1 < start_bot.1,
            "Revit attachment must align Top ({}) < Middle ({}) < Bottom ({})",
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
}
