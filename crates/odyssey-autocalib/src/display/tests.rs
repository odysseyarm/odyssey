use super::*;

struct Spec {
    dtd_mm: (u16, u16),
    cm: (u8, u8),
    res: (u16, u16),
    name: Option<&'static str>,
    extension_blocks: u8,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            dtd_mm: (1210, 680),
            cm: (121, 68),
            res: (1920, 1080),
            name: Some("TEST TV"),
            extension_blocks: 0,
        }
    }
}

fn fix_checksum(block: &mut [u8]) {
    block[127] = 0;
    let sum = block.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    block[127] = 0u8.wrapping_sub(sum);
}

fn build(spec: &Spec) -> Vec<u8> {
    let mut e = vec![0u8; BLOCK_LEN * (1 + usize::from(spec.extension_blocks))];
    e[..8].copy_from_slice(&HEADER);
    // "SAM": S=19, A=1, M=13.
    e[8..10].copy_from_slice(&((19u16 << 10) | (1 << 5) | 0x0D).to_be_bytes());
    e[10..12].copy_from_slice(&0x0F1Au16.to_le_bytes());
    e[21] = spec.cm.0;
    e[22] = spec.cm.1;
    e[126] = spec.extension_blocks;

    let (w, h) = (u32::from(spec.res.0), u32::from(spec.res.1));
    let (h_blank, v_blank) = (160u32, 62u32);
    let clock = (60.0 * f64::from((w + h_blank) * (h + v_blank)) / 10_000.0).round() as u16;
    let d = &mut e[FIRST_DESCRIPTOR..FIRST_DESCRIPTOR + DESCRIPTOR_LEN];
    d[0..2].copy_from_slice(&clock.to_le_bytes());
    d[2] = w as u8;
    d[3] = h_blank as u8;
    d[4] = (((w >> 8) as u8) << 4) | ((h_blank >> 8) as u8);
    d[5] = h as u8;
    d[6] = v_blank as u8;
    d[7] = (((h >> 8) as u8) << 4) | ((v_blank >> 8) as u8);
    d[12] = spec.dtd_mm.0 as u8;
    d[13] = spec.dtd_mm.1 as u8;
    d[14] = (((spec.dtd_mm.0 >> 8) as u8) << 4) | ((spec.dtd_mm.1 >> 8) as u8);

    if let Some(name) = spec.name {
        let at = FIRST_DESCRIPTOR + DESCRIPTOR_LEN;
        e[at + 3] = DESCRIPTOR_TAG_MONITOR_NAME;
        let mut text = name.as_bytes().to_vec();
        text.push(0x0A);
        text.resize(13, b' ');
        e[at + 5..at + 18].copy_from_slice(&text);
    }
    for block in e.as_chunks_mut::<BLOCK_LEN>().0 {
        fix_checksum(block);
    }
    e
}

#[test]
fn millimeter_precision_comes_from_the_preferred_timing() {
    let info = parse_edid(&build(&Spec::default())).unwrap();
    assert_eq!(
        info.physical_size,
        PhysicalSize::Dimensions {
            width_mm: 1210,
            height_mm: 680,
            precision: SizePrecision::Millimeters
        }
    );
    assert_eq!(info.reliability, Reliability::Reliable);
    assert_eq!(info.manufacturer, "SAM");
    assert_eq!(info.product_code, 0x0F1A);
    assert_eq!(info.monitor_name.as_deref(), Some("TEST TV"));
    assert_eq!(info.native_resolution, Some((1920, 1080)));
    assert!(
        (info.refresh_hz.unwrap() - 60.0).abs() < 0.1,
        "{:?}",
        info.refresh_hz
    );
    assert!(info.checksums_valid);
    assert_eq!(
        info.known_size(),
        Some(KnownSize::Dimensions {
            width_m: 1.21,
            height_m: 0.68
        })
    );
}

#[test]
fn twelve_bit_millimeter_fields_carry_sizes_above_255() {
    let info = parse_edid(&build(&Spec {
        dtd_mm: (3640, 2050),
        cm: (255, 205),
        res: (3840, 2160),
        ..Spec::default()
    }))
    .unwrap();
    assert!(matches!(
        info.physical_size,
        PhysicalSize::Dimensions {
            width_mm: 3640,
            height_mm: 2050,
            ..
        }
    ));
    assert_eq!(info.native_resolution, Some((3840, 2160)));
}

#[test]
fn centimeter_bytes_are_the_fallback() {
    let info = parse_edid(&build(&Spec {
        dtd_mm: (0, 0),
        ..Spec::default()
    }))
    .unwrap();
    assert_eq!(
        info.physical_size,
        PhysicalSize::Dimensions {
            width_mm: 1210,
            height_mm: 680,
            precision: SizePrecision::Centimeters
        }
    );
    assert_eq!(info.reliability, Reliability::Reliable);
}

#[test]
fn one_zero_size_byte_means_aspect_only() {
    let landscape = parse_edid(&build(&Spec {
        dtd_mm: (0, 0),
        cm: (77, 0),
        ..Spec::default()
    }))
    .unwrap();
    assert!(
        matches!(landscape.physical_size, PhysicalSize::AspectOnly(a) if (a - 1.76).abs() < 1e-9)
    );
    assert_eq!(landscape.reliability, Reliability::NoDimensions);
    assert_eq!(landscape.known_size(), None);

    let portrait = parse_edid(&build(&Spec {
        dtd_mm: (0, 0),
        cm: (0, 77),
        ..Spec::default()
    }))
    .unwrap();
    assert!(
        matches!(portrait.physical_size, PhysicalSize::AspectOnly(a) if (a - 100.0 / 176.0).abs() < 1e-9)
    );
}

#[test]
fn both_zero_is_a_projector() {
    let info = parse_edid(&build(&Spec {
        dtd_mm: (0, 0),
        cm: (0, 0),
        ..Spec::default()
    }))
    .unwrap();
    assert_eq!(info.physical_size, PhysicalSize::Undefined);
    assert_eq!(info.known_size(), None);
    assert_eq!(info.physical_aspect(), None);
}

#[test]
fn aspect_ratio_written_as_centimeters_is_a_placeholder() {
    for cm in [(16, 9), (16, 10), (4, 3)] {
        let res = if cm == (4, 3) {
            (1024, 768)
        } else if cm == (16, 10) {
            (1920, 1200)
        } else {
            (1920, 1080)
        };
        let info = parse_edid(&build(&Spec {
            dtd_mm: (0, 0),
            cm,
            res,
            ..Spec::default()
        }))
        .unwrap();
        assert_eq!(
            info.reliability,
            Reliability::Suspect(SuspectReason::AspectPlaceholder),
            "{cm:?}"
        );
        assert_eq!(info.known_size(), None);
    }
}

#[test]
fn implausible_sizes_are_suspect() {
    let tiny = parse_edid(&build(&Spec {
        dtd_mm: (80, 45),
        cm: (8, 5),
        ..Spec::default()
    }))
    .unwrap();
    assert_eq!(
        tiny.reliability,
        Reliability::Suspect(SuspectReason::TooSmall)
    );
    assert_eq!(
        judge(
            PhysicalSize::Dimensions {
                width_mm: 12_000,
                height_mm: 6_750,
                precision: SizePrecision::Millimeters
            },
            None
        ),
        Reliability::Suspect(SuspectReason::TooLarge)
    );
}

#[test]
fn aspect_that_contradicts_the_native_resolution_is_suspect() {
    let info = parse_edid(&build(&Spec {
        dtd_mm: (700, 680),
        cm: (70, 68),
        ..Spec::default()
    }))
    .unwrap();
    assert!(
        matches!(
            info.reliability,
            Reliability::Suspect(SuspectReason::AspectMismatch { .. })
        ),
        "{:?}",
        info.reliability
    );
    // 2% off is inside the tolerance.
    let near = parse_edid(&build(&Spec {
        dtd_mm: (1234, 680),
        cm: (123, 68),
        ..Spec::default()
    }))
    .unwrap();
    assert_eq!(near.reliability, Reliability::Reliable);
}

#[test]
fn bad_header_and_short_input_are_errors() {
    let mut bad = build(&Spec::default());
    bad[1] = 0;
    assert_eq!(parse_edid(&bad), Err(EdidError::BadHeader));
    assert_eq!(
        parse_edid(&bad[..100]),
        Err(EdidError::TooShort { len: 100 })
    );
}

#[test]
fn bad_checksum_is_a_flag_not_a_failure() {
    let mut edid = build(&Spec::default());
    edid[127] = edid[127].wrapping_add(1);
    let info = parse_edid(&edid).unwrap();
    assert!(!info.checksums_valid);
    assert_eq!(info.reliability, Reliability::Reliable);
}

#[test]
fn extension_blocks_are_checksummed_too() {
    let mut edid = build(&Spec {
        extension_blocks: 1,
        ..Spec::default()
    });
    assert!(parse_edid(&edid).unwrap().checksums_valid);
    edid[255] = edid[255].wrapping_add(1);
    assert!(!parse_edid(&edid).unwrap().checksums_valid);
    // A declared extension that is missing is a truncated EDID.
    let truncated = &build(&Spec {
        extension_blocks: 1,
        ..Spec::default()
    })[..BLOCK_LEN];
    assert!(!parse_edid(truncated).unwrap().checksums_valid);
}

#[test]
fn monitor_name_without_descriptor_is_none() {
    let info = parse_edid(&build(&Spec {
        name: None,
        ..Spec::default()
    }))
    .unwrap();
    assert_eq!(info.monitor_name, None);
}

fn sysfs(entries: &[(&str, &Spec, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (connector, spec, modes) in entries {
        let path = dir.path().join(connector);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("edid"), build(spec)).unwrap();
        fs::write(path.join("modes"), modes).unwrap();
    }
    // A disconnected connector has an empty edid file, and card nodes have none.
    fs::create_dir_all(dir.path().join("card1-DP-2")).unwrap();
    fs::write(dir.path().join("card1-DP-2/edid"), []).unwrap();
    fs::create_dir_all(dir.path().join("card1")).unwrap();
    dir
}

#[test]
fn sysfs_lookup_matches_connector_names() {
    let spec = Spec::default();
    let dir = sysfs(&[
        ("card1-DP-1", &spec, "1920x1080\n1280x720\n"),
        (
            "card1-HDMI-A-1",
            &Spec {
                name: Some("OTHER"),
                ..Spec::default()
            },
            "1920x1080\n",
        ),
    ]);
    let found = lookup_in_sysfs(dir.path(), Some("DP-1"), (1920, 1080));
    assert_eq!(
        found.edid.as_ref().and_then(|e| e.monitor_name.as_deref()),
        Some("TEST TV")
    );
    assert!(matches!(&found.source, LookupSource::Sysfs(p) if p.ends_with("card1-DP-1/edid")));
    assert_eq!(found.note, None);

    // X11 drivers drop the kernel's variant letter.
    let hdmi = lookup_in_sysfs(dir.path(), Some("HDMI-1"), (1920, 1080));
    assert_eq!(hdmi.edid.unwrap().monitor_name.as_deref(), Some("OTHER"));

    // Falls back to the EDID's own name.
    let by_name = lookup_in_sysfs(dir.path(), Some("test tv"), (1920, 1080));
    assert!(by_name.edid.is_some());
}

#[test]
fn raw_edid_is_read_at_a_shape_that_the_size_lookup_rejects() {
    let spec = Spec::default();
    let dir = sysfs(&[("card1-DP-1", &spec, "1920x1080\n")]);
    // A 16:10 picture on a 16:9 panel says nothing about its size.
    let rejected = lookup_in_sysfs(dir.path(), Some("DP-1"), (1920, 1200));
    assert!(rejected.edid.is_none());
    assert_eq!(
        sysfs_edid(&dir.path().join("card1-DP-1")),
        Some(build(&spec))
    );
    assert_eq!(sysfs_edid(&dir.path().join("card1-DP-2")), None);
}

#[test]
fn sysfs_lookup_accepts_other_listed_modes_and_scaled_sizes() {
    let dir = sysfs(&[("card1-DP-1", &Spec::default(), "1920x1080\n1280x1024\n")]);
    assert!(
        lookup_in_sysfs(dir.path(), Some("DP-1"), (1280, 1024))
            .edid
            .is_some(),
        "listed mode"
    );
    assert!(
        lookup_in_sysfs(dir.path(), Some("DP-1"), (1536, 864))
            .edid
            .is_some(),
        "scaled, same aspect"
    );
}

#[test]
fn sysfs_lookup_refuses_to_guess() {
    let dir = sysfs(&[("card1-DP-1", &Spec::default(), "1920x1080\n")]);
    let wrong_size = lookup_in_sysfs(dir.path(), Some("DP-1"), (1024, 768));
    assert_eq!(wrong_size.edid, None);
    assert_eq!(
        wrong_size.note,
        Some(LookupNote::ResolutionMismatch {
            native: (1920, 1080),
            screen: (1024, 768)
        })
    );
    assert_eq!(
        lookup_in_sysfs(dir.path(), Some("DP-9"), (1920, 1080)).note,
        Some(LookupNote::NotFound)
    );
    assert_eq!(
        lookup_in_sysfs(dir.path(), None, (1920, 1080)).note,
        Some(LookupNote::NoMonitorName)
    );
    assert_eq!(
        lookup_in_sysfs(dir.path(), Some("DP-2"), (1920, 1080)).note,
        Some(LookupNote::NotFound),
        "disconnected connector"
    );

    let twins = sysfs(&[
        ("card1-DP-1", &Spec::default(), "1920x1080\n"),
        ("card1-DP-3", &Spec::default(), "1920x1080\n"),
    ]);
    assert_eq!(
        lookup_in_sysfs(twins.path(), Some("TEST TV"), (1920, 1080)).note,
        Some(LookupNote::Ambiguous { candidates: 2 })
    );

    let missing = lookup_in_sysfs(
        Path::new("/nonexistent/odyssey"),
        Some("DP-1"),
        (1920, 1080),
    );
    assert_eq!(
        missing.note,
        Some(LookupNote::Unreadable(io::ErrorKind::NotFound))
    );
}

#[test]
fn mode_lines_parse_with_suffixes() {
    assert_eq!(parse_mode("1920x1080"), Some((1920, 1080)));
    assert_eq!(parse_mode("1920x1080i\n"), Some((1920, 1080)));
    assert_eq!(parse_mode("junk"), None);
}

#[test]
fn windows_monitor_paths_split_into_hardware_id_and_instance() {
    let path = r"\\?\DISPLAY#DELA0A1#5&10a2aa7&0&UID4357#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    assert_eq!(
        parse_monitor_path(path),
        Some(("DELA0A1", "5&10a2aa7&0&UID4357"))
    );
    assert_eq!(parse_monitor_path(r"\\?\PCI#VEN_10DE#4"), None);
    assert_eq!(parse_monitor_path(r"\\?\DISPLAY##x"), None);
}

#[test]
fn real_machine_lookup_never_panics() {
    // Whatever this machine has, the lookup answers without panicking or hanging.
    let _ = lookup(Some("DP-1"), (1920, 1080));
    let _ = lookup(None, (0, 0));
}
