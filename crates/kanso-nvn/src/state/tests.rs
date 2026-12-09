use super::*;
use core::ffi::CStr;

#[test]
fn blend_state_bit_packing_and_advanced_fields() {
    let mut buf = [0u64; 2];
    let p = buf.as_mut_ptr() as *mut c_void;
    unsafe {
        blend_set_defaults(p);
        let d = decode_blend(buf[0]);
        assert_eq!((d.src_rgb, d.dst_rgb, d.src_alpha, d.dst_alpha), (2, 1, 2, 1));
        assert_eq!((d.eq_rgb, d.eq_alpha, d.advanced_mode), (1, 1, 0));
        assert!(d.premultiplied_src && d.normalized_dst);
        blend_set_target(p, 7);
        blend_set_func(p, 0x61, 0x62, 5, 6);
        blend_set_equation(p, 3, 4);
        blend_set_adv_mode(p, 0x32);
        blend_set_overlap(p, 3);
        blend_set_premultiplied(p, 0);
        blend_set_normalized(p, 0);
        let b = decode_blend(buf[0]);
        assert_eq!((b.target, b.src_rgb, b.dst_rgb, b.src_alpha, b.dst_alpha), (7, 0x61, 0x62, 5, 6));
        assert_eq!((b.eq_rgb, b.eq_alpha, b.advanced_mode, b.overlap), (3, 4, 0x32, 3));
        assert!(!b.premultiplied_src && !b.normalized_dst);
        assert_eq!((blend_get_premultiplied(p), blend_get_normalized(p)), (0, 0));
        blend_set_adv_mode(p, 0x33);
        assert_eq!(blend_get_adv_mode(p), 0);
        let (mut sr, mut dr, mut sa, mut da, mut er, mut ea) = (0, 0, 0, 0, 0, 0);
        blend_get_func(p, &mut sr, &mut dr, &mut sa, &mut da);
        blend_get_equation(p, &mut er, &mut ea);
        assert_eq!((sr, dr, sa, da, er, ea), (0x61, 0x62, 5, 6, 3, 4));
    }
}

#[test]
fn color_and_channel_mask_match_ovk_replay() {
    let (mut cbuf, mut mbuf) = (0u32, 0u32);
    let (cp, mp) = (&mut cbuf as *mut u32 as *mut c_void, &mut mbuf as *mut u32 as *mut c_void);
    unsafe {
        color_set_defaults(cp);
        assert_eq!(cbuf, COLOR_DEFAULTS);
        color_set_blend_enable(cp, 2, 0x101);
        color_set_blend_enable(cp, 8, 1);
        color_set_logic_op(cp, 5);
        color_set_alpha_test(cp, 4);
        let c = decode_color(cbuf);
        assert_eq!((c.blend_enable, c.logic_op, c.alpha_func), (0b100, 5, 4));
        assert_eq!((color_get_blend_enable(cp, 2), color_get_blend_enable(cp, -1)), (1, 0));
        chmask_set_defaults(mp);
        assert_eq!(mbuf, u32::MAX);
        chmask_set(mp, 1, 1, 0, 1, 0);
        assert_eq!(ChannelMaskState { mask: mbuf }.channels(1), 0b0101);
        let mut rgba = [0u8; 4];
        chmask_get(mp, 1, &mut rgba[0], &mut rgba[1], &mut rgba[2], &mut rgba[3]);
        assert_eq!(rgba, [1, 0, 1, 0]);
    }
}

#[test]
fn poly_depth_ms_and_vertex_states_round_trip() {
    let (mut pbuf, mut dbuf, mut vabuf, mut vsbuf) = (0u32, 0u64, 0u32, 0u64);
    let mut msbuf = [0xAAu8; 16];
    unsafe {
        let pp = &mut pbuf as *mut u32 as *mut c_void;
        poly_set_defaults(pp);
        assert_eq!(pbuf, POLY_DEFAULTS);
        poly_set_cull(pp, 2);
        poly_set_front(pp, 0);
        poly_set_mode(pp, 1);
        poly_set_offset(pp, 7);
        let po = decode_polygon(pbuf);
        assert_eq!((po.cull_face, po.front_face, po.mode, po.offset_enables), (2, 0, 1, 7));
        let dp = &mut dbuf as *mut u64 as *mut c_void;
        ds_set_defaults(dp);
        assert_eq!(dbuf, DEPTH_STENCIL_DEFAULTS);
        ds_set_test(dp, 1);
        ds_set_stencil_test(dp, 1);
        ds_set_stencil_func(dp, 2, 3);
        ds_set_stencil_op(dp, 1, 4, 5, 6);
        let ds = decode_depth_stencil(dbuf);
        assert!(ds.depth_test && ds.depth_write && ds.stencil_test);
        assert_eq!(
            (ds.front.func, ds.back.func, ds.front.fail, ds.front.zfail, ds.front.zpass, ds.back.zpass),
            (8, 3, 4, 5, 6, 1)
        );
        let mp = msbuf.as_mut_ptr() as *mut c_void;
        ms_set_defaults(mp);
        ms_set_samples(mp, 4);
        ms_set_cov_mod(mp, 2);
        ms_set_c2c_en(mp, 1);
        ms_set_c2c_out(mp, 3);
        ms_set_sl_en(mp, 1);
        ms_set_sl_grid(mp, 1);
        ms_set_sample_locations(mp, 0, 4, ptr::null());
        let mut raw = [0u8; MS_SIZE];
        raw.copy_from_slice(&msbuf[..MS_SIZE]);
        let ms = decode_multisample(raw);
        assert!(ms.enable && ms.coverage_to_color && ms.sample_locations && ms.sample_locations_grid);
        assert_eq!((ms.samples, ms.coverage_modulation, ms.coverage_to_color_output), (4, 2, 3));
        let vap = &mut vabuf as *mut u32 as *mut c_void;
        va_set_defaults(vap);
        va_set_format(vap, 0x2A, 0x7_FFFF);
        va_set_stream(vap, 31);
        let va = decode_vertex_attrib(vabuf);
        assert_eq!((va.format, va.offset, va.stream), (0x2A, 0x7_FFFF, 31));
        let vsp = &mut vsbuf as *mut u64 as *mut c_void;
        vs_set_defaults(vsp);
        vs_set_stride(vsp, 0x1_0000_0020);
        vs_set_divisor(vsp, 3);
        let vs = decode_vertex_stream(vsbuf);
        assert_eq!((vs.stride, vs.divisor), (0x20, 3));
    }
}

#[test]
fn fill_state_procs_exports_unique_nul_terminated_entries() {
    let mut table = [OvkProcEntry { name: ptr::null(), fn_ptr: ptr::null_mut() }; 96];
    let n = unsafe { fill_state_procs(&mut table) };
    assert_eq!(n, 79);
    let mut names = std::collections::HashSet::new();
    for entry in &table[..n] {
        assert!(!entry.name.is_null() && !entry.fn_ptr.is_null());
        let s = unsafe { CStr::from_ptr(entry.name) }.to_str().expect("utf8");
        assert!(names.insert(s), "duplicate proc {s}");
    }
    assert!(names.contains("nvnBlendStateSetAdvancedMode"));
    assert!(names.contains("nvnMultisampleStateSetCoverageModulationMode"));
    let mut small = [OvkProcEntry { name: ptr::null(), fn_ptr: ptr::null_mut() }; 4];
    assert_eq!(unsafe { fill_state_procs(&mut small) }, 4);
}
