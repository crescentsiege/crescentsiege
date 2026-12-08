//! Generated OpenType fixtures for CPU text acceptance tests.

#[cfg(test)]
pub(super) mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use cs_formats::{
        font::{
            self,
            raster_settings::{Advance, Hinting, Pen, RasterSettings},
            roles::{Face, FontRole, FontRoles, LineFeed, Mode, Outline, Shadow, Shaping, SizeBasis},
        },
        layout::{self, Font},
    };
    use cs_ui::{
        controls::{ControlState, Controls, list::Row},
        draw::{GlyphAtlasUpdate, UiDrawList, UiFilter, UiTexture},
        text::{AtlasConfig, TextDraw, TextEngine, TextMetrics},
        tree::UiTree,
    };
    use write_fonts::{
        FontBuilder,
        read::tables::glyf::CurvePoint,
        tables::{
            cmap::Cmap,
            gdef::Gdef,
            glyf::{GlyfLocaBuilder, Glyph, SimpleGlyph},
            gpos::{
                AnchorFormat1, BaseArray, BaseRecord, Gpos, MarkArray, MarkBasePosFormat1, MarkRecord,
                PairPos, PairPosFormat1, PairSet, PairValueRecord, PositionLookup, ValueRecord,
            },
            gsub::{
                Gsub, Ligature, LigatureSet, LigatureSubstFormat1, SingleSubstFormat2, SubstitutionLookup,
            },
            head::Head,
            hhea::Hhea,
            hmtx::{Hmtx, LongMetric},
            layout::{
                ClassDefFormat1, Feature, FeatureList, FeatureRecord, LangSys, Lookup, LookupFlag,
                LookupList, Script, ScriptList, ScriptRecord,
            },
            loca::LocaFormat,
            maxp::Maxp,
            name::Name,
            os2::Os2,
            post::Post,
        },
        types::{GlyphId16, Tag},
    };

    const LATIN: &str = "fonts/latin.ttf";
    const HANGUL: &str = "fonts/hangul.ttf";
    const JAPANESE: &str = "fonts/japanese.ttf";
    const ARABIC: &str = "fonts/arabic.ttf";
    const SAMPLE: &str = "fi A\u{0301} 한 日 ببت";

    fn id(n: u16) -> GlyphId16 {
        GlyphId16::new(n)
    }

    fn script(tag: &[u8; 4], feature_count: u16) -> ScriptList {
        ScriptList::new(vec![ScriptRecord::new(
            Tag::new(tag),
            Script::new(Some(LangSys::new((0..feature_count).collect())), vec![]),
        )])
    }

    fn features(tags: &[[u8; 4]]) -> FeatureList {
        FeatureList::new(
            tags.iter()
                .enumerate()
                .map(|(index, tag)| FeatureRecord::new(Tag::new(tag), Feature::new(None, vec![index as u16])))
                .collect(),
        )
    }

    fn gsub_latin(builder: &mut FontBuilder<'_>) {
        let ligature = LigatureSubstFormat1::new(
            vec![id(1)].into(),
            vec![LigatureSet::new(vec![Ligature::new(id(3), vec![id(2)])])],
        );
        builder
            .add_table(&Gsub::new(
                script(b"latn", 1),
                features(&[*b"liga"]),
                LookupList::new(vec![SubstitutionLookup::Ligature(Lookup::new(
                    LookupFlag::empty(),
                    vec![ligature],
                ))]),
            ))
            .unwrap();
    }

    fn gpos_latin(builder: &mut FontBuilder<'_>) {
        builder
            .add_table(&Gdef::new(
                Some(ClassDefFormat1::new(id(4), vec![1, 3]).into()),
                None,
                None,
                None,
            ))
            .unwrap();
        let acute = MarkRecord::new(0, AnchorFormat1::new(0, 0).into());
        let base = BaseRecord::new(vec![Some(AnchorFormat1::new(360, 710).into())]);
        let mark_to_base = MarkBasePosFormat1::new(
            vec![id(5)].into(),
            vec![id(4)].into(),
            MarkArray::new(vec![acute]),
            BaseArray::new(vec![base]),
        );
        let pair = PairPosFormat1::new(
            vec![id(4)].into(),
            vec![PairSet::new(vec![PairValueRecord::new(
                id(7),
                ValueRecord::new().with_x_advance(-150),
                ValueRecord::new(),
            )])],
        );
        builder
            .add_table(&Gpos::new(
                script(b"latn", 2),
                features(&[*b"kern", *b"mark"]),
                LookupList::new(vec![
                    PositionLookup::Pair(Lookup::new(LookupFlag::empty(), vec![PairPos::Format1(pair)])),
                    PositionLookup::MarkToBase(Lookup::new(LookupFlag::empty(), vec![mark_to_base])),
                ]),
            ))
            .unwrap();
    }

    fn gsub_arabic(builder: &mut FontBuilder<'_>) {
        // This face uses three positional forms so joining is observable independently
        // of the visual order of the clusters.
        let lookups = [(12, 15), (11, 13), (11, 14)].map(|(from, to)| {
            let sub = SingleSubstFormat2::new(vec![id(from)].into(), vec![id(to)]);
            SubstitutionLookup::Single(Lookup::new(LookupFlag::empty(), vec![sub.into()]))
        });
        builder
            .add_table(&Gsub::new(
                script(b"arab", 3),
                features(&[*b"fina", *b"init", *b"medi"]),
                LookupList::new(lookups.into()),
            ))
            .unwrap();
    }

    fn make_font(mappings: &[(char, u16)], glyph_count: u16, advance: u16) -> FontBuilder<'static> {
        make_font_with_outline(mappings, glyph_count, advance, &[(30, 0), (200, 620), (480, 0)])
    }

    fn make_font_with_outline(
        mappings: &[(char, u16)],
        glyph_count: u16,
        advance: u16,
        outline: &[(i16, i16)],
    ) -> FontBuilder<'static> {
        make_font_with_metrics(mappings, glyph_count, advance, outline, [1000, 900, 300], &[])
    }

    fn make_font_with_metrics(
        mappings: &[(char, u16)],
        glyph_count: u16,
        advance: u16,
        outline: &[(i16, i16)],
        [units_per_em, ascent, descent]: [u16; 3],
        instructions: &[u8],
    ) -> FontBuilder<'static> {
        let mut builder = FontBuilder::default();
        let mut glyphs = GlyfLocaBuilder::new();
        let mut metrics = Vec::new();
        for glyph in 0..glyph_count {
            // A triangle at a non-integral pixel location exercises grayscale coverage.
            let points = if glyph == 5 {
                &[(0, 0), (120, 180), (200, 0)]
            } else {
                outline
            };
            let bearing = points.iter().map(|&(x, _)| x).min().unwrap();
            let advance = if glyph == 5 {
                0
            } else if glyph == 6 {
                300
            } else {
                advance
            };
            metrics.push(LongMetric::new(advance, bearing));
            if glyph == 6 {
                glyphs.add_glyph(&Glyph::Empty).unwrap();
            } else {
                let mut glyph = SimpleGlyph {
                    contours: vec![
                        points
                            .iter()
                            .map(|&(x, y)| CurvePoint::new(x, y, true))
                            .collect::<Vec<_>>()
                            .into(),
                    ],
                    instructions: instructions.to_vec(),
                    ..SimpleGlyph::default()
                };
                glyph.recompute_bounding_box();
                glyphs.add_glyph(&glyph).unwrap();
            }
        }
        let (glyf, loca, format) = glyphs.build();
        let head = Head {
            units_per_em,
            x_min: outline.iter().map(|&(x, _)| x).min().unwrap().min(0),
            x_max: outline.iter().map(|&(x, _)| x).max().unwrap().max(200),
            y_min: outline.iter().map(|&(_, y)| y).min().unwrap().min(0),
            y_max: outline.iter().map(|&(_, y)| y).max().unwrap().max(180),
            index_to_loc_format: i16::from(format == LocaFormat::Long),
            ..Head::default()
        };
        let hhea = Hhea {
            ascender: 800.into(),
            descender: (-200).into(),
            line_gap: 100.into(),
            number_of_h_metrics: glyph_count,
            advance_width_max: advance.into(),
            ..Hhea::default()
        };
        let os2 = Os2 {
            us_win_ascent: ascent,
            us_win_descent: descent,
            ..Os2::default()
        };
        let cmap = Cmap::from_mappings(mappings.iter().map(|&(ch, glyph)| (ch, id(glyph).into()))).unwrap();
        let maxp = if instructions.is_empty() {
            Maxp::new(glyph_count)
        } else {
            Maxp {
                num_glyphs: glyph_count,
                max_points: Some(outline.len() as u16),
                max_contours: Some(1),
                max_composite_points: Some(0),
                max_composite_contours: Some(0),
                max_zones: Some(1),
                max_twilight_points: Some(0),
                max_storage: Some(0),
                max_function_defs: Some(0),
                max_instruction_defs: Some(0),
                max_stack_elements: Some(4),
                max_size_of_instructions: Some(instructions.len() as u16),
                max_component_elements: Some(0),
                max_component_depth: Some(0),
            }
        };
        builder
            .add_table(&head)
            .unwrap()
            .add_table(&hhea)
            .unwrap()
            .add_table(&Hmtx::new(metrics, vec![]))
            .unwrap()
            .add_table(&maxp)
            .unwrap()
            .add_table(&os2)
            .unwrap()
            .add_table(&cmap)
            .unwrap()
            .add_table(&Name::default())
            .unwrap()
            .add_table(&Post::default())
            .unwrap()
            .add_table(&glyf)
            .unwrap()
            .add_table(&loca)
            .unwrap();
        builder
    }

    fn fixtures() -> [(&'static str, Arc<[u8]>); 4] {
        let mut latin = make_font(
            &[
                ('f', 1),
                ('i', 2),
                ('A', 4),
                ('\u{0301}', 5),
                (' ', 6),
                ('B', 7),
                ('C', 8),
            ],
            9,
            556,
        );
        gsub_latin(&mut latin);
        gpos_latin(&mut latin);
        let mut arabic = make_font(&[('ب', 11), ('ت', 12)], 16, 680);
        gsub_arabic(&mut arabic);
        [
            (LATIN, latin.build().into()),
            (HANGUL, make_font(&[('한', 9)], 10, 860).build().into()),
            (
                JAPANESE,
                make_font(&[('日', 10), ('한', 10)], 11, 910).build().into(),
            ),
            (ARABIC, arabic.build().into()),
        ]
    }

    pub(in crate::front) fn role() -> FontRole {
        let mut role = font_role(LATIN);
        role.fallback = ["hangul", "japanese", "arabic"].map(str::to_owned).into();
        role
    }

    fn font_role(asset: &str) -> FontRole {
        FontRole {
            regular: Face {
                asset: asset.into(),
                index: 0,
            },
            bold: None,
            italic: None,
            bold_italic: None,
            fallback: Vec::new(),
            size: 15.0,
            mode: Mode::Smooth,
            outline: None,
            shadow: None,
            size_basis: SizeBasis::Em,
            shaping: Shaping::Full,
            clip_to_cell: false,
        }
    }

    fn font() -> Font {
        Font {
            role: "ui".into(),
            size: 15.0,
            bold: false,
            italic: false,
        }
    }

    pub(in crate::front) fn engine(role: FontRole, config: AtlasConfig) -> TextEngine {
        let assets = fixtures();
        for (_, bytes) in &assets {
            font::validate(bytes).unwrap();
        }
        let roles = [
            ("ui", role),
            ("hangul", font_role(HANGUL)),
            ("japanese", font_role(JAPANESE)),
            ("arabic", font_role(ARABIC)),
        ];
        load_engine(roles, &assets, config)
    }

    fn load_engine<'a>(
        roles: impl IntoIterator<Item = (&'a str, FontRole)>,
        assets: &[(&str, Arc<[u8]>)],
        config: AtlasConfig,
    ) -> TextEngine {
        load_engine_with_raster(roles, assets, config, None)
    }

    fn load_engine_with_raster<'a>(
        roles: impl IntoIterator<Item = (&'a str, FontRole)>,
        assets: &[(&str, Arc<[u8]>)],
        config: AtlasConfig,
        raster: Option<RasterSettings>,
    ) -> TextEngine {
        TextEngine::with_font_assets_and_capture_raster(
            FontRoles {
                roles: roles
                    .into_iter()
                    .map(|(name, role)| (name.to_owned(), role))
                    .collect(),
            },
            assets.iter().map(|&(name, _)| name),
            |asset| {
                assets
                    .iter()
                    .find(|(name, _)| *name == asset)
                    .map(|(_, bytes)| Arc::clone(bytes))
            },
            config,
            raster,
        )
        .unwrap()
    }

    #[test]
    fn t_ref_01_tst_012_raster_maps_coverage_before_upload() {
        let table = [13, 27, 104, 201, 243];
        let raster =
            RasterSettings::new(Hinting::None, Pen::Quarter, table.len() as u16, table.into()).unwrap();
        let expected = |coverage: u8| {
            let level = (f64::from(coverage) * (table.len() - 1) as f64 / 255.0).round() as usize;
            table[level]
        };
        for coverage in 0..=255 {
            assert_eq!(raster.alpha(coverage), expected(coverage), "{coverage}");
        }

        let assets = fixtures();
        let upload = |raster| {
            let mut engine =
                load_engine_with_raster([("ui", role())], &assets, AtlasConfig::default(), raster);
            let list = draw(&mut engine, &font(), "A");
            let [_, GlyphAtlasUpdate::Upload { size, coverage, .. }] = list.glyph_atlas_updates.as_slice()
            else {
                panic!("expected one glyph upload");
            };
            (*size, coverage.clone())
        };
        let ([width, height], unmodified) = upload(None);
        assert!(unmodified.iter().any(|&coverage| coverage > 0 && coverage < 255));
        let (size, mapped) = upload(Some(raster));
        assert_eq!(size, [width, height]);
        assert_eq!(mapped.len(), unmodified.len());
        let [width, height] = size.map(|axis| axis as usize);
        for (index, (input, output)) in unmodified.into_iter().zip(mapped).enumerate() {
            let x = index % width;
            let y = index / width;
            let gutter = x == 0 || y == 0 || x == width - 1 || y == height - 1;
            assert_eq!(output, if gutter { 0 } else { expected(input) }, "({x}, {y})");
        }
    }

    #[test]
    fn t_ref_01_tst_012_raster_identity_preserves_unhinted_draws() {
        let assets = fixtures();
        let raster = RasterSettings::new(Hinting::None, Pen::Quarter, 256, (0..=255).collect()).unwrap();
        for mode in [Mode::Smooth, Mode::Crisp] {
            let render = |raster| {
                let mut role = role();
                role.mode = mode;
                role.outline = Some(Outline {
                    colour: 0x8044_5566,
                    width: 1,
                });
                role.shadow = Some(Shadow {
                    colour: 0x8033_2211,
                    offset: [1, 2],
                });
                let mut engine =
                    load_engine_with_raster([("ui", role)], &assets, AtlasConfig::default(), raster);
                let mut list = UiDrawList::default();
                engine
                    .begin_frame(&mut list)
                    .draw(
                        &Font {
                            bold: true,
                            italic: true,
                            ..font()
                        },
                        1.0,
                        SAMPLE,
                        TextDraw {
                            origin: [10.4, 3.6],
                            colour: 0x80ab_cdef,
                            drop_shadow: true,
                            ..TextDraw::default()
                        },
                    )
                    .unwrap();
                list
            };
            assert_eq!(render(Some(raster.clone())), render(None));
        }
    }

    #[test]
    fn t_ref_01_tst_012_raster_v40_snaps_horizontal_stems_only() {
        // SVTCA selects Y, then X. Each PUSHB[4]/MDAP[1] sequence rounds all
        // four points on the selected axis. In v40 the X moves are suppressed.
        let instructions = [
            0x00, 0xb3, 0, 1, 2, 3, 0x2f, 0x2f, 0x2f, 0x2f, 0x01, 0xb3, 0, 1, 2, 3, 0x2f, 0x2f, 0x2f, 0x2f,
        ];
        let mut face = make_font_with_metrics(
            &[('A', 1)],
            2,
            700,
            &[(125, 120), (125, 360), (625, 360), (625, 120)],
            [1000, 900, 300],
            &instructions,
        );
        let bytes = face.build();
        font::validate(&bytes).unwrap();
        let assets = [(LATIN, bytes.into())];
        let draw_stem = |hinting| {
            let raster = RasterSettings::new(hinting, Pen::Whole, 256, (0..=255).collect()).unwrap();
            let mut engine = load_engine_with_raster(
                [("ui", font_role(LATIN))],
                &assets,
                AtlasConfig::default(),
                Some(raster),
            );
            pixels(&draw(&mut engine, &Font { size: 9.0, ..font() }, "A")) // 12 ppem, baseline y = 11.
        };
        let unhinted = draw_stem(Hinting::None);
        assert!((1..255).contains(&unhinted[&(3, 6)]));
        assert!((1..255).contains(&unhinted[&(3, 9)]));
        let hinted = draw_stem(Hinting::TruetypeV40);
        assert_eq!(
            hinted
                .iter()
                .filter_map(|(&(x, y), &alpha)| (x == 3).then_some((y, alpha)))
                .collect::<Vec<_>>(),
            [(7, 255), (8, 255), (9, 255)],
        );
        for x in [1, 7] {
            assert_eq!(hinted[&(x, 8)], unhinted[&(x, 8)]);
            assert!((1..255).contains(&hinted[&(x, 8)]));
        }
    }

    #[test]
    fn t_ref_01_ref_003_v40_rounds_advances_through_26_6() {
        let mut face = make_font_with_metrics(
            &[('A', 1)],
            2,
            651,
            &[(0, 0), (0, 1024), (512, 1024), (512, 0)],
            [2048, 1600, 448],
            &[],
        );
        let assets = [(LATIN, face.build().into())];
        let font = Font { size: 8.0, ..font() }; // 11 ppem.
        let hinted = RasterSettings::new(Hinting::TruetypeV40, Pen::Whole, 256, (0..=255).collect()).unwrap();
        let mut round = hinted.clone();
        round.advance = Some(Advance::Round);
        for (raster, expected) in [(None, 3.0), (Some(hinted), 4.0), (Some(round), 3.0)] {
            let mut engine = load_engine_with_raster(
                [("ui", font_role(LATIN))],
                &assets,
                AtlasConfig::default(),
                raster,
            );
            let line = engine.shape_line(&font, 1.0, "AA").unwrap();
            assert_eq!(line.glyphs[0].advance, expected);
            assert_eq!(line.glyphs[1].position[0], expected);
            assert_eq!(line.measurement.width, 2.0 * expected);
            let list = draw(&mut engine, &font, "AA");
            assert_eq!(list.quads[1].rect[0] - list.quads[0].rect[0], expected);
        }
    }

    #[test]
    fn t_ref_01_tst_012_raster_whole_pens_round_both_axes() {
        let assets = fixtures();
        let render = |pen, origin| {
            let raster = RasterSettings::new(Hinting::None, pen, 256, (0..=255).collect()).unwrap();
            let mut engine =
                load_engine_with_raster([("ui", role())], &assets, AtlasConfig::default(), Some(raster));
            let mut list = UiDrawList::default();
            engine
                .begin_frame(&mut list)
                .draw(
                    &font(),
                    1.0,
                    "A\u{301}BA",
                    TextDraw {
                        origin,
                        ..TextDraw::default()
                    },
                )
                .unwrap();
            list
        };
        let integral_origin = [0.0, 1.0];
        let fractional_origin = [0.38, 0.62];
        let integral = render(Pen::Whole, integral_origin);
        let whole = render(Pen::Whole, fractional_origin);
        assert_eq!(whole.glyph_atlas_updates, integral.glyph_atlas_updates);
        let shaped = engine(role(), AtlasConfig::default())
            .shape_line(&font(), 1.0, "A\u{301}BA")
            .unwrap();
        assert_eq!(whole.quads.len(), shaped.glyphs.len());
        for ((whole, integral), glyph) in whole.quads.iter().zip(&integral.quads).zip(shaped.glyphs) {
            for axis in 0..2 {
                let position = glyph.position[axis];
                let shift =
                    (position + fractional_origin[axis]).round() - (position + integral_origin[axis]).round();
                assert_eq!(whole.rect[axis], integral.rect[axis] + shift);
            }
        }
        for origin in [[0.38, 1.0], [0.0, 0.62]] {
            assert_ne!(
                render(Pen::Quarter, origin).glyph_atlas_updates,
                whole.glyph_atlas_updates
            );
        }
    }

    #[test]
    fn t_str_03_cpu_mixed_scripts_ligature_mark_attachment_and_joining() {
        let mut engine = engine(role(), AtlasConfig::default());
        let line = engine.shape_line(&font(), 1.0, SAMPLE).unwrap();
        assert_eq!(
            line.glyphs.iter().map(|glyph| glyph.glyph_id).collect::<Vec<_>>(),
            [3, 6, 4, 5, 6, 9, 6, 10, 6, 15, 14, 13],
        );
        let base = line.glyphs[2];
        let mark = line.glyphs[3];
        assert_eq!(mark.cluster, base.cluster);
        assert_eq!(mark.advance, 0.0);
        assert!((mark.position[0] - base.position[0] - 7.2).abs() < 0.001);
        assert!((base.position[1] - mark.position[1] - 14.2).abs() < 0.001);
        let arabic = &line.glyphs[9..];
        assert!(
            arabic
                .windows(2)
                .all(|pair| pair[0].cluster > pair[1].cluster && pair[0].position[0] < pair[1].position[0])
        );
        let isolated = engine.shape_line(&font(), 1.0, "ب").unwrap();
        assert_eq!(isolated.glyphs[0].glyph_id, 11);
        let decomposed = engine.shape_line(&font(), 1.0, "한").unwrap();
        assert_eq!(decomposed.glyphs.len(), 1);
        assert_eq!(decomposed.glyphs[0].glyph_id, 9);
        let measured = engine.measure(&font(), 1.0, SAMPLE);
        assert_eq!(measured, line.measurement);
        assert_eq!(measured.carets[1].byte_offset, 1); // Between the ligature's two characters.
        assert!(
            !measured
                .carets
                .iter()
                .any(|stop| stop.byte_offset == base.cluster + 1)
        );
        assert_eq!(
            measured
                .carets
                .iter()
                .filter(|stop| stop.byte_offset == arabic[2].cluster)
                .count(),
            2
        );

        let mut list = UiDrawList::default();
        engine
            .begin_frame(&mut list)
            .draw(&font(), 1.0, SAMPLE, TextDraw::default())
            .unwrap();
        assert_eq!(list.quads.len(), 8); // Spaces have advances but no ink.
    }

    #[test]
    fn t_str_03_cpu_crisp_is_binary_and_pixel_snapped() {
        for mode in [Mode::Smooth, Mode::Crisp] {
            let mut role = role();
            role.mode = mode;
            let mut engine = engine(role, AtlasConfig::default());
            let mut list = UiDrawList::default();
            engine
                .begin_frame(&mut list)
                .draw(
                    &font(),
                    1.0,
                    SAMPLE,
                    TextDraw {
                        origin: [10.4, 3.6],
                        ..TextDraw::default()
                    },
                )
                .unwrap();
            let coverage: Vec<_> = list
                .glyph_atlas_updates
                .iter()
                .filter_map(|update| match update {
                    GlyphAtlasUpdate::Upload { coverage, .. } => Some(coverage.as_slice()),
                    _ => None,
                })
                .flatten()
                .copied()
                .collect();
            assert!(coverage.contains(&255));
            assert!(coverage.contains(&0));
            assert_eq!(
                coverage.iter().any(|&alpha| alpha > 0 && alpha < 255),
                mode == Mode::Smooth
            );
            assert!(list.quads.iter().all(
                |quad| quad.filter == UiFilter::Point && quad.rect.iter().all(|edge| edge.fract() == 0.0)
            ));
        }
    }

    #[test] // UIS-062.
    fn cell_metrics_line_feeds_and_draw_byte_limit() {
        let mut role = role();
        role.size_basis = SizeBasis::Cell;
        role.shaping = Shaping::Plain;
        let mut engine = engine(role, AtlasConfig::default());
        let font = font();
        let line = engine.shape_line(&font, 1.25, "AB").unwrap();
        // size = 15 pt * 96/72 * 1.25, win height = 1200 units, ascent = 900 units.
        assert_eq!(line.measurement.line_height, 25.0);
        assert_eq!(line.glyphs[0].position, [0.0, 19.0]);
        assert_eq!(line.glyphs[0].advance, 12.0);
        assert_eq!(line.glyphs[1].position, [12.0, 19.0]);
        assert_eq!(line.measurement.width, 24.0);

        let mut list = UiDrawList::default();
        let mut frame = engine.begin_frame(&mut list);
        frame
            .draw(
                &font,
                1.25,
                "AB\r\n\nA",
                TextDraw {
                    line_spacing: 2.0,
                    ..TextDraw::default()
                },
            )
            .unwrap();
        let [first, second, third] = list.quads.as_slice() else {
            panic!("expected three glyph quads")
        };
        assert_eq!(second.rect[0] - first.rect[0], 12.0);
        assert_eq!(third.rect[0], first.rect[0]);
        assert_eq!(third.rect[1] - first.rect[1], 54.0);

        let mut list = UiDrawList::default();
        let mut frame = engine.begin_frame(&mut list);
        let text = format!("{}\n한B", "A".repeat(2046));
        assert_eq!(frame.measure(&font, 1.0, &text).width, 2046.0 * 9.0);
        frame.draw(&font, 1.0, &text, TextDraw::default()).unwrap();
        assert_eq!(list.quads.len(), 2046);

        let text = format!("{}한B", "A".repeat(2047));
        let last_stop = engine.measure(&font, 1.0, &text).carets.pop().unwrap();
        assert_eq!(last_stop.byte_offset, 2047);
    }

    #[test] // STR-026 and the UIS-033 shadow primitive.
    fn text_effects_emit_back_to_front_and_preserve_alpha() {
        let mut role = role();
        role.mode = Mode::Crisp;
        role.shadow = Some(Shadow {
            colour: 0xff01_0203,
            offset: [-1, 1],
        });
        role.outline = Some(Outline {
            colour: 0x8004_0506,
            width: 1,
        });
        let mut engine = engine(role, AtlasConfig::default());
        let mut list = UiDrawList::default();
        engine
            .begin_frame(&mut list)
            .draw_role(
                "ui",
                1.0,
                "A",
                TextDraw {
                    colour: 0x80ab_cdef,
                    drop_shadow: true,
                    ..TextDraw::default()
                },
            )
            .unwrap();
        let [drop1, drop2, shadow, outline, fill] = list.quads.as_slice() else {
            panic!("expected three shadows, an outline and a fill");
        };
        for (quad, [dx, dy], colour) in [
            (drop1, [1.0, 1.0], 0x8000_0000),
            (drop2, [2.0, 2.0], 0x8000_0000),
            (shadow, [-1.0, 1.0], 0x8001_0203),
        ] {
            let [left, top, right, bottom] = fill.rect;
            assert_eq!(quad.rect, [left + dx, top + dy, right + dx, bottom + dy]);
            assert_eq!(quad.uv, fill.uv);
            assert_eq!(quad.colour, colour);
        }
        let [left, top, right, bottom] = fill.rect;
        assert_eq!(outline.rect, [left - 1.0, top - 1.0, right + 1.0, bottom + 1.0]);
        assert_eq!(outline.colour, 0x4004_0506);
        assert_eq!(fill.colour, 0x80ab_cdef);
    }

    #[test]
    fn t_str_05_point_sizes_cell_metrics_and_integer_advances() {
        let font = Font { size: 10.0, ..font() };
        for (basis, ascent, descent, height, advance) in [
            (SizeBasis::Cell, 10.0, 3.0, 13.0, 6.0),
            (SizeBasis::Em, 12.0, 4.0, 16.0, 7.0),
        ] {
            let mut role = role();
            role.size_basis = basis;
            let engine = engine(role, AtlasConfig::default());
            let line = engine.shape_line(&font, 1.0, "AAA").unwrap();
            assert_eq!(line.measurement.line_height, height);
            assert_eq!(line.measurement.line_height - line.glyphs[0].position[1], descent);
            assert_eq!(line.measurement.width, advance * 3.0);
            for (i, glyph) in line.glyphs.iter().enumerate() {
                assert_eq!(glyph.position, [i as f32 * advance, ascent]);
                assert_eq!(glyph.advance, advance);
            }
        }

        let mut role = role();
        role.size_basis = SizeBasis::Cell;
        let engine = engine(role, AtlasConfig::default());
        for (size, scale, cell, ascent) in [
            (8.0, 1.0, 11.0, 8.0),
            (9.0, 1.0, 12.0, 9.0),
            (10.0, 1.0, 13.0, 10.0),
            // The requested 15 px gives a 13 px em; its 12 + 4 is clamped to the 15 px cell (Q-1637).
            (11.0, 1.0, 15.0, 12.0),
            (12.0, 1.0, 16.0, 12.0),
            (10.0, 1.25, 17.0, 13.0),
            (9.375, 1.0, 13.0, 10.0), // Exactly 12.5 pixels before rounding P.
            (1.0, 0.125, 1.0, 1.0),
        ] {
            let font = Font { size, ..font.clone() };
            let line = engine.shape_line(&font, scale, "A").unwrap();
            assert_eq!(line.measurement.line_height, cell, "{size} pt at scale {scale}");
            assert_eq!(line.glyphs[0].position[1], ascent, "{size} pt at scale {scale}");
        }
    }

    #[test]
    fn t_str_05_cell_em_rounds_before_scaling() {
        let mut face = make_font_with_metrics(
            &[('A', 1)],
            2,
            2048,
            &[(0, 0), (0, 2048), (2048, 2048), (2048, 0)],
            [2048, 1854, 434],
            &[],
        );
        let assets = [(LATIN, face.build().into())];
        let mut role = font_role(LATIN);
        role.size_basis = SizeBasis::Cell;
        let mut engine = load_engine([("ui", role)], &assets, AtlasConfig::default());
        for (size, cell, em) in [
            (8.0, 11.0, 10.0),
            (9.0, 12.0, 11.0),
            (10.0, 13.0, 12.0), // 11 + 3 is clamped to P 13 (STR-025, Q-1637).
            (11.0, 15.0, 13.0),
            (12.0, 16.0, 14.0),
        ] {
            let font = Font { size, ..font() };
            let line = engine.shape_line(&font, 1.0, "A").unwrap();
            assert_eq!(line.measurement.line_height, cell);
            assert_eq!(line.glyphs[0].advance, em);
            let coverage = pixels(&draw(&mut engine, &font, "A"));
            assert_eq!(coverage.len(), (em * em) as usize);
        }
    }

    fn cell_extent_engine(basis: SizeBasis) -> TextEngine {
        let mut face = make_font_with_metrics(
            &[('A', 1)],
            2,
            2048,
            &[(-256, -1024), (-256, 3072), (2304, 3072), (2304, -1024)],
            [2048, 1901, 483],
            &[],
        );
        let assets = [(LATIN, face.build().into())];
        let mut role = font_role(LATIN);
        role.size_basis = basis;
        role.clip_to_cell = true;
        load_engine([("ui", role)], &assets, AtlasConfig::default())
    }

    #[test] // T-STR-05 (STR-025), T-UIS-05 (UIS-062).
    fn t_str_05_cell_extent_clips_glyphs_and_line_feeds_use_the_renderer_height() {
        let mut engine = cell_extent_engine(SizeBasis::Cell);
        let mut size_feed_engine = cell_extent_engine(SizeBasis::Cell.with_line_feed(LineFeed::Size));
        for (size, pixels, em, ascent, descent) in [
            (8.0, 11.0, 9.0, 8.0, 2.0),
            (9.0, 12.0, 10.0, 9.0, 2.0),
            (10.0, 13.0, 11.0, 10.0, 3.0),
            (11.0, 15.0, 13.0, 12.0, 3.0),
            (12.0, 16.0, 14.0, 13.0, 3.0),
        ] {
            let font = Font { size, ..font() };
            let cell = ascent + descent;
            let line = engine.shape_line(&font, 1.0, "A").unwrap();
            assert_eq!(line.measurement.line_height, cell);
            assert_eq!(line.glyphs[0].position[1], ascent);
            assert_eq!(line.glyphs[0].advance, em);

            let list = draw(&mut engine, &font, "A\nA");
            assert_eq!(list.quads[0].rect, [0.0, 0.0, em, cell]);
            assert_eq!(list.quads[1].rect, [0.0, cell, em, cell + cell]);

            let list = draw(&mut size_feed_engine, &font, "A\nA");
            assert_eq!(list.quads[0].rect, [0.0, 0.0, em, cell]);
            assert_eq!(list.quads[1].rect, [0.0, pixels, em, pixels + cell]);
            assert_eq!(
                size_feed_engine.text_height(&font, 1.0, "A\nA\nA", 1.0),
                3.0 * (pixels + 1.0)
            );
        }

        let mut engine = cell_extent_engine(SizeBasis::Em);
        let font = Font { size: 9.0, ..font() };
        let list = draw(&mut engine, &font, "A\nA");
        // At 12 px per em, the measured height is 11 + 3 px.
        assert_eq!(list.quads[0].rect, [0.0, 0.0, 12.0, 14.0]);
        assert_eq!(list.quads[1].rect, [0.0, 14.0, 12.0, 28.0]);
    }

    #[test] // T-UIS-02 (UIS-033, UIS-035).
    fn t_uis_02_text_and_list_controls_measure_the_rounded_cell_extent() {
        let layout = layout::read(
            br#"
format = 1
design_size = [60, 24]
[root]
kind = "window"
rect = [0, 0, 60, 24]
[[root.children]]
kind = "text"
id = "centred"
font = { role = "ui", size = 8 }
rect = [0, 0, 20, 18]
single_line = true
valign = "middle"
text = { literal = "A" }
[[root.children]]
kind = "text"
id = "multiline"
font = { role = "ui", size = 8 }
rect = [20, 0, 40, 22]
line_spacing = 1
text = { literal = "A\nA\nA" }
[[root.children]]
kind = "list"
id = "list"
font = { role = "ui", size = 8 }
rect = [40, 0, 60, 21]
"#,
        )
        .unwrap();
        let mut tree = UiTree::new(&layout.root, Default::default());
        let list = tree.find(["list"]).unwrap();
        let ControlState::List(state) = &mut tree.node_mut(list).unwrap().control else {
            unreachable!()
        };
        state.set_rows(vec![Row::new("A"); 3]);

        let mut controls = Controls::new(
            cell_extent_engine(SizeBasis::Cell.with_line_feed(LineFeed::Size)),
            Default::default(),
        );
        controls.record_text(true);
        controls.draw_layout(&tree, &mut UiDrawList::default()).unwrap();
        let bounds: Vec<_> = controls.drawn_text().iter().map(|line| line.bounds).collect();
        assert_eq!(
            bounds,
            [
                [0.0, 4.0, 9.0, 14.0], // Centre the 10 px extent in an 18 px control.
                [20.0, 0.0, 29.0, 10.0],
                [20.0, 12.0, 29.0, 22.0], // Two measured lines fit, drawn at the renderer's step.
                [40.0, 0.0, 49.0, 10.0],
                [40.0, 10.0, 49.0, 20.0], // The list's row step uses the measured height.
            ],
        );
    }

    #[test]
    fn t_str_05_zero_windows_metrics_use_hhea_without_line_gap() {
        let mut face = make_font(&[('A', 1)], 2, 556);
        face.add_table(&Os2::default()).unwrap();
        let assets = [(LATIN, face.build().into())];
        let engine = load_engine([("ui", font_role(LATIN))], &assets, AtlasConfig::default());
        let line = engine
            .shape_line(&Font { size: 10.0, ..font() }, 1.0, "A")
            .unwrap();
        assert_eq!(line.glyphs[0].position[1], 10.0);
        assert_eq!(line.measurement.line_height, 13.0);
    }

    #[test]
    fn t_str_05_plain_keeps_script_shaping_without_optional_features() {
        let font = Font { size: 10.0, ..font() };
        for (shaping, fi, pair_advance) in [
            (Shaping::Plain, &[1, 2][..], 14.0),
            (Shaping::Full, &[3][..], 12.0),
        ] {
            let mut role = role();
            role.shaping = shaping;
            let engine = engine(role, AtlasConfig::default());
            let glyph_ids = |line: &cs_ui::text::ShapedLine| {
                line.glyphs.iter().map(|glyph| glyph.glyph_id).collect::<Vec<_>>()
            };
            assert_eq!(glyph_ids(&engine.shape_line(&font, 1.0, "fi").unwrap()), fi);
            let pair = engine.shape_line(&font, 1.0, "AB").unwrap();
            assert_eq!(glyph_ids(&pair), [4, 7]);
            assert_eq!(pair.measurement.width, pair_advance);
            assert_eq!(pair.glyphs[0].position[0], 0.0);
            assert_eq!(pair.glyphs[1].position[0], pair_advance - 7.0);
            assert!(pair.glyphs.iter().all(|glyph| glyph.advance == 7.0));
            let smaller = Font {
                size: 7.5,
                ..font.clone()
            };
            let smaller_pair = engine.shape_line(&smaller, 1.0, "AB").unwrap();
            // The kerning pair is -1.5 px at 10 pixels per em.
            let expected = if shaping == Shaping::Full { 10.0 } else { 12.0 };
            assert_eq!(smaller_pair.measurement.width, expected);

            let marked = engine.shape_line(&font, 1.0, "A\u{0301}").unwrap();
            assert_eq!(glyph_ids(&marked), [4, 5]);
            let [base, mark] = marked.glyphs.as_slice() else {
                unreachable!()
            };
            assert_eq!(base.cluster, mark.cluster);
            assert_eq!(mark.advance, 0.0);
            assert!((mark.position[0] - base.position[0] - 4.68).abs() < 0.001);
            assert!((base.position[1] - mark.position[1] - 9.23).abs() < 0.001);

            let arabic = engine.shape_line(&font, 1.0, "ببت").unwrap();
            assert_eq!(glyph_ids(&arabic), [15, 14, 13]);
            assert_eq!(
                arabic
                    .glyphs
                    .iter()
                    .map(|glyph| glyph.cluster)
                    .collect::<Vec<_>>(),
                [4, 2, 0]
            );
        }
    }

    #[test]
    fn t_str_05_clip_to_cell_cuts_coverage_on_every_side() {
        let outline = [(-300, -500), (-300, 1600), (1100, 1600), (1100, -500)];
        let assets = [(
            LATIN,
            make_font_with_outline(&[('A', 1)], 2, 556, &outline)
                .build()
                .into(),
        )];
        let font = Font { size: 10.0, ..font() };
        let mut role = font_role(LATIN);
        role.size_basis = SizeBasis::Cell;
        let mut engine = load_engine([("ui", role.clone())], &assets, AtlasConfig::default());
        let unclipped = pixels(&draw(&mut engine, &font, "A"));
        assert!(unclipped.keys().any(|&(x, _)| x < 0));
        assert!(unclipped.keys().any(|&(x, _)| x >= 6));
        assert!(unclipped.keys().any(|&(_, y)| y < 0));
        assert!(unclipped.keys().any(|&(_, y)| y >= 13));

        role.clip_to_cell = true;
        let mut engine = load_engine([("ui", role)], &assets, AtlasConfig::default());
        let clipped = pixels(&draw(&mut engine, &font, "A"));
        let expected = unclipped
            .into_iter()
            .filter(|&((x, y), _)| (0..6).contains(&x) && (0..13).contains(&y))
            .collect();
        assert_eq!(clipped.len(), 6 * 13);
        assert_eq!(clipped, expected);
    }

    #[test]
    fn t_str_07_synthetic_bold_expands_coverage_rightward_and_increases_advance() {
        for (basis, width) in [(SizeBasis::Em, 3), (SizeBasis::Cell, 2)] {
            let mut role = role();
            role.size_basis = basis;
            let mut engine = engine(role, AtlasConfig::default());
            let normal = Font { size: 48.0, ..font() };
            let bold = Font {
                bold: true,
                ..normal.clone()
            };
            let normal_width = engine.measure(&normal, 1.0, "A").width;
            assert_eq!(engine.measure(&bold, 1.0, "A").width, normal_width + width as f32);
            let normal = pixels(&draw(&mut engine, &normal, "A"));
            let bold = pixels(&draw(&mut engine, &bold, "A"));
            let mut expected = BTreeMap::new();
            for ((x, y), alpha) in normal {
                for dx in 0..=width {
                    let pixel = expected.entry((x + dx, y)).or_insert(0);
                    *pixel = (*pixel).max(alpha);
                }
            }
            assert_eq!(bold, expected);
        }
    }

    #[test]
    fn t_str_07_synthetic_italic_matches_sheared_outline_about_baseline() {
        let outline = [(0, -5000), (0, 5000), (400, 5000), (400, -5000)];
        let sheared = [(-1063, -5000), (1063, 5000), (1463, 5000), (-663, -5000)];
        let assets = [
            (
                LATIN,
                make_font_with_outline(&[('A', 1)], 2, 556, &outline)
                    .build()
                    .into(),
            ),
            (
                JAPANESE,
                make_font_with_outline(&[('A', 1)], 2, 556, &sheared)
                    .build()
                    .into(),
            ),
        ];
        let mut engine = load_engine(
            [("ui", font_role(LATIN)), ("sheared", font_role(JAPANESE))],
            &assets,
            AtlasConfig::default(),
        );
        let font = font();
        let italic = Font {
            italic: true,
            ..font.clone()
        };
        let reference = Font {
            role: "sheared".into(),
            ..font.clone()
        };
        assert_eq!(
            engine.measure(&font, 1.0, "A").width,
            engine.measure(&italic, 1.0, "A").width
        );
        let actual = pixels(&draw(&mut engine, &italic, "A"));
        assert!(!actual.is_empty());
        assert_eq!(actual, pixels(&draw(&mut engine, &reference, "A")));
    }

    #[test]
    fn t_str_07_collection_indices_and_fallback_use_asking_role_settings() {
        const COLLECTION: &str = "fonts/collection.ttc";
        let first = make_font(&[('A', 1)], 2, 556).build();
        let second = make_font(&[('A', 2), ('日', 3)], 4, 900).build();
        let collection = collection([first, second]);
        assert_eq!(font::validate(&collection).unwrap().faces, 2);
        let assets = [(COLLECTION, collection)];
        let mut asking = font_role(COLLECTION);
        asking.size = 10.0;
        asking.size_basis = SizeBasis::Cell;
        asking.shaping = Shaping::Plain;
        asking.mode = Mode::Crisp;
        asking.fallback.push("japanese".into());
        asking.shadow = Some(Shadow {
            colour: 0xff12_3456,
            offset: [3, -2],
        });
        asking.outline = Some(Outline {
            colour: 0xff65_4321,
            width: 1,
        });

        let mut fallback = font_role(COLLECTION);
        fallback.regular.index = 1;
        fallback.size = 36.0;
        let mut engine = load_engine(
            [("ui", asking), ("japanese", fallback)],
            &assets,
            AtlasConfig::default(),
        );
        let font = Font {
            size: 10.0,
            role: "unmapped".into(),
            ..font()
        };
        let line = engine.shape_line(&font, 1.0, "A日").unwrap();
        assert_eq!((line.glyphs[0].glyph_id, line.glyphs[0].advance), (1, 6.0));
        assert_eq!((line.glyphs[1].glyph_id, line.glyphs[1].advance), (3, 10.0));
        let mut list = UiDrawList::default();
        engine
            .begin_frame(&mut list)
            .draw_role("unmapped", 1.0, "日", TextDraw::default())
            .unwrap();
        let [shadow, outline, fill] = list.quads.as_slice() else {
            unreachable!()
        };
        assert_eq!(shadow.colour, 0xff12_3456);
        assert_eq!(outline.colour, 0xff65_4321);
        let glyph_pixels = pixels(&UiDrawList {
            quads: vec![fill.clone()],
            ..list
        });
        assert!(!glyph_pixels.is_empty());
        assert!(glyph_pixels.values().all(|&value| value == 255));
        assert!(glyph_pixels.keys().all(|&(x, y)| x < 10 && y > 0));
        let direct = Font {
            role: "japanese".into(),
            ..font
        };
        assert_eq!(
            engine.shape_line(&direct, 1.0, "A").unwrap().glyphs[0].glyph_id,
            2
        );
    }

    #[test]
    fn t_str_07_empty_profile_uses_first_release_font_and_no_fonts_draw_nothing() {
        let assets = fixtures();
        let mut engine = load_engine([], &assets, AtlasConfig::default());
        let first = engine.shape_line(&font(), 1.0, "ب").unwrap();
        assert_eq!(first.glyphs[0].glyph_id, 11); // Arabic sorts first.
        assert!(!pixels(&draw(&mut engine, &font(), "ب")).is_empty());

        let mut engine = load_engine([], &[], AtlasConfig::default());
        assert_eq!(engine.measure(&font(), 1.0, "A").width, 0.0);
        let list = draw(&mut engine, &font(), "A");
        assert!(list.quads.is_empty());
        assert!(list.glyph_atlas_updates.is_empty());
    }

    #[test]
    fn t_str_07_tries_remaining_style_faces_and_falls_back_for_uncovered_characters() {
        let assets = [
            (LATIN, make_font(&[('A', 1)], 2, 556).build().into()),
            (HANGUL, make_font(&[('B', 2)], 3, 556).build().into()),
            (
                JAPANESE,
                make_font(&[('B', 3), ('\u{0301}', 5)], 6, 556).build().into(),
            ),
        ];
        let mut asking = font_role(LATIN);
        asking.bold = Some(Face {
            asset: HANGUL.into(),
            index: 0,
        });
        asking.fallback.push("fallback".into());
        let engine = load_engine(
            [("ui", asking), ("fallback", font_role(JAPANESE))],
            &assets,
            AtlasConfig::default(),
        );
        let line = engine.shape_line(&font(), 1.0, "BA\u{0301}").unwrap();
        let ids: Vec<_> = line.glyphs.iter().map(|glyph| glyph.glyph_id).collect();
        assert_eq!(ids, [2, 1, 5]); // B uses ui's bold face before the fallback role.
        assert!(line.measurement.carets.iter().all(|caret| caret.byte_offset != 2));
    }

    fn collection(fonts: [Vec<u8>; 2]) -> Arc<[u8]> {
        let mut bytes = b"ttcf\x00\x01\x00\x00\x00\x00\x00\x02".to_vec();
        bytes.extend([0; 8]);
        for (i, mut font) in fonts.into_iter().enumerate() {
            let start = bytes.len() as u32;
            let offset = 12 + i * 4;
            bytes[offset..offset + 4].copy_from_slice(&start.to_be_bytes());
            let count = u16::from_be_bytes(font[4..6].try_into().unwrap());
            let (records, _) = font[12..].as_chunks_mut::<16>();
            for record in records.iter_mut().take(usize::from(count)) {
                let offset = u32::from_be_bytes(record[8..12].try_into().unwrap());
                record[8..12].copy_from_slice(&(start + offset).to_be_bytes());
            }
            bytes.extend(font);
            bytes.resize(bytes.len().next_multiple_of(4), 0);
        }
        bytes.into()
    }

    fn draw(engine: &mut TextEngine, font: &Font, text: &str) -> UiDrawList {
        let mut list = UiDrawList::default();
        engine
            .begin_frame(&mut list)
            .draw(font, 1.0, text, TextDraw::default())
            .unwrap();
        list
    }

    // Resolve the visible texels of one glyph quad against its freshly uploaded mask.
    fn pixels(list: &UiDrawList) -> BTreeMap<(i32, i32), u8> {
        let [quad] = list.quads.as_slice() else {
            panic!("expected one glyph quad")
        };
        let [left, top, right, bottom] = quad.rect.map(|v| v as i32);
        let [u, v, ..] = quad.uv.map(|v| v as u32);
        for update in &list.glyph_atlas_updates {
            let GlyphAtlasUpdate::Upload {
                atlas,
                origin: [x, y],
                size: [w, h],
                coverage,
            } = update
            else {
                continue;
            };
            if quad.texture != UiTexture::GlyphAtlas(*atlas)
                || !(u >= *x && u < x + w && v >= *y && v < y + h)
            {
                continue;
            }
            let mut pixels = BTreeMap::new();
            for py in top..bottom {
                for px in left..right {
                    let row = v - y + (py - top) as u32;
                    let col = u - x + (px - left) as u32;
                    let alpha = coverage[(row * w + col) as usize];
                    if alpha > 0 {
                        pixels.insert((px, py), alpha);
                    }
                }
            }
            return pixels;
        }
        panic!("expected glyph upload");
    }

    #[test] // STR-023.
    fn atlas_reuses_glyphs_evicts_lru_and_preserves_current_frame() {
        let mut role = role();
        role.mode = Mode::Crisp;
        let mut engine = engine(
            role,
            AtlasConfig {
                page_size: [24, 16],
                max_pages: 1,
            },
        );
        let font = font();

        let first = draw(&mut engine, &font, "AB");
        let [
            GlyphAtlasUpdate::Create { atlas, .. },
            GlyphAtlasUpdate::Upload { .. },
            GlyphAtlasUpdate::Upload { .. },
        ] = first.glyph_atlas_updates.as_slice()
        else {
            panic!("expected one page with two glyphs")
        };
        let second = draw(&mut engine, &font, "A");
        assert!(second.glyph_atlas_updates.is_empty());
        assert_eq!(first.quads[0].uv, second.quads[0].uv);

        let third = draw(&mut engine, &font, "CA");
        assert_eq!(third.quads[0].uv, first.quads[1].uv); // C took B's rectangle.
        assert_eq!(third.quads[1].uv, first.quads[0].uv);
        assert_eq!(third.glyph_atlas_updates.len(), 1);

        let overfull = draw(&mut engine, &font, "ACB");
        let [a, c] = overfull.quads.as_slice() else {
            panic!("expected two glyphs to fit and B to be deferred");
        };
        assert_eq!(a.uv, third.quads[1].uv);
        assert_eq!(c.uv, third.quads[0].uv);
        assert!(overfull.glyph_atlas_updates.is_empty());

        let mut recovery = UiDrawList::default();
        let mut frame = engine.begin_frame(&mut recovery);
        frame.draw(&font, 1.0, "C", TextDraw::default()).unwrap();
        // The retry reserves room for B before the draw requests A again.
        frame.draw(&font, 1.0, "AB", TextDraw::default()).unwrap();
        let [c, b] = recovery.quads.as_slice() else {
            panic!("expected C and B to draw and A to be deferred");
        };
        assert_eq!(b.uv, first.quads[0].uv); // B took A's rectangle.
        assert_eq!(c.uv, third.quads[0].uv);
        assert!(matches!(recovery.glyph_atlas_updates.as_slice(),
            [GlyphAtlasUpdate::Upload { atlas: used, .. }] if used == atlas));

        let retried = draw(&mut engine, &font, "A");
        assert_eq!(retried.quads.len(), 1);
        assert!(matches!(retried.glyph_atlas_updates.as_slice(),
            [GlyphAtlasUpdate::Upload { atlas: used, .. }] if used == atlas));

        engine.clear_glyphs();
        let cleared = draw(&mut engine, &font, "B");
        assert!(matches!(cleared.glyph_atlas_updates.as_slice(),
            [GlyphAtlasUpdate::Remove { atlas: old }, GlyphAtlasUpdate::Create { atlas: new, .. },
            GlyphAtlasUpdate::Upload { atlas: used, .. }] if old == atlas && new == used && new != old));
    }
}
