//! Suite de tests de host para `pizza-sdk` (`cargo test --manifest-path sdk/pizza-sdk/Cargo.toml`).

use crate::fb::{StrBuf, crc32};
use crate::ffi::{
    INPUT_KEY_BYTE, INPUT_TOUCH_DOWN, INPUT_TOUCH_MOVE, INPUT_TOUCH_UP, InputEvent,
};
use crate::ui::{
    BTN_FLAG_TOGGLE, Button, Grid, INPUT_FLAG_NUM_ONLY, Insets, KbdLayout, Keyboard, LayerStack,
    List, Rect, Role, Segmented, ShiftMode, Signal, SignalKind, SignalQueue, Slider, Stepper,
    Switch, TOUCH_REPEAT_DELAY_MS, TOUCH_REPEAT_RATE_MS, TextInput, Timer, Track, fit_utf8,
    text_width, utf8_glyph_count,
};

fn touch(kind: u32, x: i32, y: i32) -> InputEvent {
    InputEvent {
        kind,
        x,
        y,
        key: 0,
        flags: 0,
    }
}

#[test]
fn strbuf_utf8_fixed_ipv4_and_crc32() {
    let mut sb = StrBuf::<16>::new();
    sb.push_str("Año:");
    sb.push_i32(-42);
    assert_eq!(sb.as_str(), "Año:-42");
    assert!(!sb.truncated());
    assert!(sb.pop_char());
    assert_eq!(sb.as_str(), "Año:-4");

    // Verificar que nunca corta en medio de un codepoint UTF-8 multibyte
    let mut tiny = StrBuf::<3>::new();
    tiny.push_str("añb"); // 'a'(1) + 'ñ'(2) = 3 B, 'b' truncado
    assert_eq!(tiny.as_str(), "añ");
    assert!(tiny.truncated());
    assert!(tiny.pop_char());
    assert_eq!(tiny.as_str(), "a");

    let mut fx = StrBuf::<24>::new();
    fx.push_fixed(-235, 10, 1);
    assert_eq!(fx.as_str(), "-23.5");
    fx.clear();
    fx.push_fixed(5, 100, 2);
    assert_eq!(fx.as_str(), "0.05");
    fx.clear();
    fx.push_ipv4([192, 168, 1, 35]);
    assert_eq!(fx.as_str(), "192.168.1.35");

    // Vector IEEE 802.3 estándar
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
}

#[test]
fn utf8_glyph_count_and_fit_truncation() {
    assert_eq!(utf8_glyph_count("Señal 23°C"), 10);
    assert_eq!(text_width("Señal", 2), 5 * 8 * 2);

    let mut out = StrBuf::<32>::new();
    let g = fit_utf8(&mut out, "Configuración", 8);
    assert_eq!(g, 8);
    assert_eq!(out.as_str(), "Config..");
}

#[test]
fn grid_strict_budget_never_exceeds_bounds() {
    let bounds = Rect::new(10, 20, 400, 300);

    // 4 tracks fijos de 250 px (1000 px pedidos) dentro de 400 px -> deben escalarse sin salirse
    let cols = [Track::px(250), Track::px(250), Track::px(250), Track::px(250)];
    let rows = [Track::pct(60), Track::pct(60), Track::fr(1)];
    let g = Grid::tracks(bounds, Some(&cols), 4, Some(&rows), 3, Insets::all(10), 8, 8);

    for r in 0..3u8 {
        for c in 0..4u8 {
            let cell = g.cell(c, r);
            if cell.is_valid() {
                assert!(cell.x >= bounds.x);
                assert!(cell.y >= bounds.y);
                assert!(cell.x + cell.w <= bounds.x + bounds.w);
                assert!(cell.y + cell.h <= bounds.y + bounds.h);
            }
        }
    }
    // Las filas fijas (pct 60 + pct 60) consumen el 100% del presupuesto y la fila fr(1) colapsa a 0 px sin overflow
    assert!(g.row_h[0] > 0 && g.row_h[1] > 0);
    assert_eq!(g.row_h[2], 0);
    assert!(g.col_w[0] + g.col_w[1] + g.col_w[2] + g.col_w[3] + 3 * g.gap_x <= g.inner.w);
    assert!(g.row_h[0] + g.row_h[1] + g.row_h[2] + 2 * g.gap_y <= g.inner.h);

    // Sub-grilla anidada sobre las filas válidas también acotada estrictamente al padre
    let sub = g.sub_uniform(1, 0, 2, 2, 3, 2, Insets::all(4), 6, 6);
    let host = g.span(1, 0, 2, 2);
    for r in 0..2u8 {
        for c in 0..3u8 {
            let sc = sub.cell(c, r);
            assert!(sc.is_valid());
            assert!(sc.x >= host.x && sc.y >= host.y);
            assert!(sc.x + sc.w <= host.x + host.w);
            assert!(sc.y + sc.h <= host.y + host.h);
        }
    }
}

#[test]
fn layer_stack_modal_blocks_lower_layers() {
    let vp = Rect::new(0, 0, 800, 1280);
    let mut ls = LayerStack::new(vp);
    ls.add(0, vp, true, false);
    ls.add(1, Rect::new(100, 400, 600, 400), false, true);

    assert_eq!(ls.top_hit(20, 20), Some(0));
    assert!(ls.can_receive_input(0, 20, 20));

    // Al abrir la capa modal 1, incluso toques fuera de su rectángulo bloquean capa 0
    ls.set_visible(1, true);
    assert_eq!(ls.top_hit(20, 20), Some(1));
    assert!(!ls.can_receive_input(0, 20, 20));
    assert!(ls.can_receive_input(1, 200, 500));

    ls.set_visible(1, false);
    assert_eq!(ls.top_hit(20, 20), Some(0));
}

#[test]
fn signal_queue_and_wrap_safe_timer() {
    let mut q = SignalQueue::new();
    for i in 0..40 {
        let _ = q.emit_values(SignalKind::TimerTick, i, i, 0);
    }
    assert_eq!(q.pending(), 32);
    assert_eq!(q.dropped, 8);
    let first = q.pop().unwrap();
    assert_eq!(first.source_id, 0);

    // Timer wrap-safe cruzando u32::MAX
    let mut tmr = Timer::new(100, true);
    tmr.reset(u32::MAX - 40);
    assert!(!tmr.tick(u32::MAX));
    assert!(tmr.tick(60)); // (60 - (MAX - 40)) wrapping = 101 >= 100
    assert!(!tmr.tick(120));
    assert!(tmr.tick(160));
}

#[test]
fn button_and_list_disambiguate_drag_vs_tap() {
    let mut q = SignalQueue::new();
    let mut btn = Button::new(7, Rect::new(0, 0, 120, 60), "Toggle", Role::Primary);
    btn.flags |= BTN_FLAG_TOGGLE;
    btn.handle_touch(&touch(INPUT_TOUCH_DOWN, 50, 30), 100, &mut q);
    btn.handle_touch(&touch(INPUT_TOUCH_UP, 55, 32), 200, &mut q);
    assert!(btn.toggled);

    let mut list = List::<4>::new(50, Rect::new(0, 0, 300, 160));
    for i in 1..=6 {
        list.push_ring(i, "Evento", "OK", Role::Info, i);
    }
    assert_eq!(list.len(), 4);
    assert_eq!(list.items()[0].id, 3); // FIFO ring descartó 1 y 2

    // Arrastre vertical > 14 px hace scroll pero NO selecciona/activa el ítem
    q.clear();
    list.handle_touch(&touch(INPUT_TOUCH_DOWN, 100, 100), &mut q);
    list.handle_touch(&touch(INPUT_TOUCH_MOVE, 100, 50), &mut q);
    list.handle_touch(&touch(INPUT_TOUCH_UP, 100, 50), &mut q);
    assert!(list.scroll_px > 0);
    assert!(q.is_empty());

    // Alerta externa por señal inserta en la lista
    let alert = Signal::with_text(SignalKind::Alert, 99, Role::Danger as i32, 0, "Falla");
    assert!(list.on_signal(&alert));
    assert_eq!(list.items().last().unwrap().title(), "Falla");
}

#[test]
fn controls_slider_stepper_switch_segmented() {
    let mut q = SignalQueue::new();

    let mut sld = Slider::new(1, Rect::new(0, 0, 300, 80), "Brillo", 0, 100, 50, Role::Primary);
    sld.step = 10;
    sld.handle_touch(&touch(INPUT_TOUCH_DOWN, 290, 50), &mut q);
    assert_eq!(sld.value, 100);
    sld.handle_touch(&touch(INPUT_TOUCH_MOVE, 10, 50), &mut q);
    assert_eq!(sld.value, 0);
    sld.handle_touch(&touch(INPUT_TOUCH_UP, 10, 50), &mut q);
    let mut saw_commit = false;
    while let Some(s) = q.pop() {
        if s.kind == SignalKind::ValueCommit && s.i0 == 0 {
            saw_commit = true;
        }
    }
    assert!(saw_commit);

    let mut stp = Stepper::new(2, Rect::new(0, 0, 300, 60), "Hz", 0, 100, 50, 5, Role::Info);
    stp.handle_touch(&touch(INPUT_TOUCH_DOWN, 280, 30), 1000, &mut q);
    assert_eq!(stp.value, 55);
    stp.tick(1000 + TOUCH_REPEAT_DELAY_MS + TOUCH_REPEAT_RATE_MS, &mut q);
    assert_eq!(stp.value, 60);
    stp.handle_touch(&touch(INPUT_TOUCH_UP, 280, 30), 2000, &mut q);

    let mut sw = Switch::new(3, Rect::new(0, 0, 240, 60), "LED", false, Role::Success);
    sw.handle_touch(&touch(INPUT_TOUCH_DOWN, 100, 30), &mut q);
    sw.handle_touch(&touch(INPUT_TOUCH_UP, 100, 30), &mut q);
    assert!(sw.checked);

    let mut seg = Segmented::new(4, Rect::new(0, 0, 400, 56), &["A", "B", "C", "D"], 0, Role::Primary);
    seg.handle_touch(&touch(INPUT_TOUCH_DOWN, 350, 28), &mut q);
    seg.handle_touch(&touch(INPUT_TOUCH_UP, 350, 28), &mut q);
    assert_eq!(seg.selected, 3);
}

#[test]
fn keyboard_gap_hit_utf8_and_cancel_revert() {
    let mut q = SignalQueue::new();
    let mut inp = TextInput::<32>::new(10, Rect::new(0, 0, 400, 64), "SSID", "", KbdLayout::Alpha);
    inp.set_text("hola");

    let mut kbd = Keyboard::new(20, Keyboard::default_rect(Rect::new(0, 0, 800, 1280)));
    kbd.open_for(&mut inp);
    assert!(kbd.visible);
    assert_eq!(kbd.text(), "hola");
    assert_eq!(kbd.shift_mode, ShiftMode::Off);

    let key_ev = |ch: u8| InputEvent {
        kind: INPUT_KEY_BYTE,
        x: 0,
        y: 0,
        key: ch as u32,
        flags: 0,
    };

    // Toque táctil en un gap entre teclas (sin zonas muertas) debe seleccionar la tecla más cercana
    let kr = kbd.rect;
    let tap_x = kr.x + kr.w / 2;
    let tap_y = kr.y + 120; // zona de teclas superiores
    assert!(kbd.handle_input(&touch(INPUT_TOUCH_DOWN, tap_x, tap_y), 100, &mut q));
    assert!(kbd.handle_input(&touch(INPUT_TOUCH_UP, tap_x, tap_y), 110, &mut q));
    assert_eq!(kbd.len(), 5); // escribió exactamente 1 tecla sin perder el toque
    assert!(kbd.handle_input(&key_ev(0x08), 115, &mut q));
    assert_eq!(kbd.text(), "hola");

    // Escribir vía teclado físico COM4 + backspace UTF-8
    assert!(kbd.handle_input(&key_ev(b'!'), 120, &mut q));
    assert_eq!(kbd.text(), "hola!");
    assert!(kbd.handle_input(&key_ev(0x08), 125, &mut q));
    assert_eq!(kbd.text(), "hola");

    // Cancelar (ESC) NO modifica el TextInput original
    assert!(kbd.handle_input(&key_ev(b'X'), 120, &mut q));
    assert!(kbd.handle_input(&key_ev(27), 130, &mut q));
    assert!(!kbd.visible);
    kbd.unfocus(&mut inp);
    assert_eq!(inp.text(), "hola");
    assert!(!inp.focused);

    // Reabrir en modo NUM_ONLY y confirmar con Enter
    inp.flags |= INPUT_FLAG_NUM_ONLY;
    kbd.open_for(&mut inp);
    assert_eq!(kbd.layout, KbdLayout::Numpad);
    assert!(kbd.handle_input(&key_ev(b'9'), 200, &mut q));
    assert!(kbd.handle_input(&key_ev(b'\n'), 210, &mut q));
    assert!(kbd.apply_to(&mut inp));
    assert_eq!(inp.text(), "hola9");
}

#[test]
fn game_math_fx16_trig_and_rng() {
    use crate::game::math::*;

    assert_eq!(fx_to_int(fx_mul(fx_from_int(3), fx_from_int(7))), 21);
    assert_eq!(fx_mul(fx_from_int(-4), FX_HALF), fx_from_int(-2));
    assert_eq!(fx_div(fx_from_int(15), fx_from_int(4)), (3 << 16) + (3 << 14)); // 3.75 exacto
    assert_eq!(fx_div(fx_from_int(-10), fx_from_int(2)), fx_from_int(-5));
    assert_eq!(isqrt_u32(144), 12);
    assert_eq!(fx_to_int(fx_sqrt(fx_from_int(9))), 3);

    // Identidades trigonométricas (1024 pasos por vuelta)
    assert_eq!(fx_sin(0), 0);
    assert_eq!(fx_sin(ANG_90), FX_ONE);
    assert_eq!(fx_sin(ANG_180), 0);
    assert_eq!(fx_sin(ANG_270), -FX_ONE);
    assert_eq!(fx_cos(0), FX_ONE);
    assert_eq!(fx_cos(ANG_90), 0);
    assert_eq!(fx_cos(ANG_180), -FX_ONE);
    // sin^2(45°) + cos^2(45°) ≈ 1.0
    let s45 = fx_sin(128);
    let c45 = fx_cos(128);
    let sum = fx_mul(s45, s45) + fx_mul(c45, c45);
    assert!((sum - FX_ONE).abs() < 64);

    let mut rng = Rng::new(12345);
    let a = rng.next_u32();
    let b = rng.next_u32();
    assert_ne!(a, b);
}

#[test]
fn game_surface_indexed8_sprites_zbuf_and_25d() {
    use crate::game::math::{FX_ONE, fx_from_int};
    use crate::game::surface::*;

    let mut fb = [0u16; 64 * 48];
    let mut gs = GameSurface::new(&mut fb, 64, 48, 64);

    // Paleta 8-bit + blit indexado
    let mut rgb768 = [0u8; 768];
    rgb768[3] = 255; // índice 1 = rojo
    rgb768[7] = 255; // índice 2 = verde
    let mut pal = Palette256::new();
    pal.set_rgb888(&rgb768);
    assert_eq!(pal.entries[1], rgb565(255, 0, 0));
    assert_eq!(pal.entries[2], rgb565(0, 255, 0));

    let idx_buf = [1u8; 16 * 8];
    gs.blit_indexed8(&idx_buf, 16, 8, 16, &pal);
    assert_eq!(gs.pixels[0], rgb565(255, 0, 0));
    assert_eq!(gs.pixels[7 * 64 + 15], rgb565(255, 0, 0));
    assert_eq!(gs.pixels[16], 0);

    // Sprite con colorkey + Z-buffer 1D (columna 4 ocluida, columna 5 visible)
    let ck = rgb565(255, 0, 255);
    let fg = rgb565(0, 255, 255);
    let spr_px = [ck, fg, fg, fg];
    let spr = Sprite { pixels: &spr_px, w: 2, h: 2, stride: 2, colorkey: ck as u32 };
    let mut zbuf = [fx_from_int(10); 64];
    zbuf[4] = fx_from_int(1); // pared más cerca en x=4
    gs.clear(0);
    gs.blit_sprite_scaled_z(Some(&zbuf), 4, 4, 2, 2, &spr, fx_from_int(3), 31);
    assert_eq!(gs.pixels[5 * 64 + 4], 0);  // bloqueado por Z-buffer
    assert_eq!(gs.pixels[5 * 64 + 5], fg); // visible

    // Columna texturizada + triángulo flat + sombra
    let tex = [rgb565(200, 100, 50); 4 * 4];
    gs.clear(0);
    gs.draw_tex_column(10, 4, 20, &tex, 4, 4, 1, 16);
    assert_eq!(gs.pixels[10 * 64 + 10], rgb565_shade(rgb565(200, 100, 50), 16));
    assert_eq!(gs.pixels[3 * 64 + 10], 0);

    gs.fill_triangle(20, 10, 30, 10, 25, 20, 0xFFFF);
    assert_eq!(gs.pixels[12 * 64 + 25], 0xFFFF);
    assert_eq!(gs.pixels[10 * 64 + 25], 0xFFFF);
    assert_eq!(gs.pixels[21 * 64 + 25], 0);

    // Span texturizado potencia de 2
    gs.draw_tex_span(30, 0, 16, 0, 0, FX_ONE, 0, &tex, 3, 3, 2, 31);
    assert_eq!(gs.pixels[30 * 64 + 7], rgb565(200, 100, 50));
}

#[test]
fn game_virtual_pad_multitouch_and_serial_timeout() {
    use crate::game::pad::*;

    let mut pad = VirtualPad::empty();
    pad.init(1280, 800);

    let touch_f = |kind: u32, x: i32, y: i32, fid: u32| InputEvent {
        kind,
        x,
        y,
        key: 0,
        flags: fid,
    };

    // Dedo 0 mueve stick hacia arriba + dedo 1 mantiene FIRE al mismo tiempo (multitouch real)
    pad.feed_event(&touch_f(INPUT_TOUCH_DOWN, pad.stick_cx, pad.stick_cy - pad.stick_radius, 0), 100);
    pad.feed_event(&touch_f(INPUT_TOUCH_DOWN, pad.buttons[0].cx, pad.buttons[0].cy, 1), 105);
    pad.update(110);
    assert_ne!(pad.held & BTN_UP, 0);
    assert_ne!(pad.held & BTN_FIRE, 0);
    assert_ne!(pad.just_pressed & BTN_FIRE, 0);
    assert!(pad.stick_y < -200);

    // Siguiente tick sin cambios -> just_pressed limpio, held intacto
    pad.update(140);
    assert_eq!(pad.just_pressed & BTN_FIRE, 0);
    assert_ne!(pad.held & BTN_FIRE, 0);

    // Soltar dedo 1 (FIRE) mantiene dedo 0 (stick UP)
    pad.feed_event(&touch_f(INPUT_TOUCH_UP, pad.buttons[0].cx, pad.buttons[0].cy, 1), 150);
    pad.update(155);
    assert_eq!(pad.held & BTN_FIRE, 0);
    assert_ne!(pad.just_released & BTN_FIRE, 0);
    assert_ne!(pad.held & BTN_UP, 0);

    // Tecla serial 'e' (USE) expira automáticamente tras 180 ms
    let key_e = InputEvent { kind: INPUT_KEY_BYTE, x: 0, y: 0, key: b'e' as u32, flags: 0 };
    pad.feed_event(&key_e, 200);
    pad.update(210);
    assert_ne!(pad.held & BTN_USE, 0);
    pad.update(400);
    assert_eq!(pad.held & BTN_USE, 0);

    // Un TOUCH_MOVE de un finger_id desconocido JAMÁS debe capturar el stick ni botones
    pad.feed_event(&touch_f(INPUT_TOUCH_UP, pad.stick_cx, pad.stick_cy, 0), 410);
    pad.update(415);
    assert!(!pad.stick_held);
    pad.feed_event(&touch_f(INPUT_TOUCH_MOVE, pad.stick_cx + 40, pad.stick_cy, 7), 420);
    pad.update(425);
    assert!(!pad.stick_held);
    assert_eq!(pad.held, 0);

    // Guardia por zona: si el dedo dueño del stick cruza a la zona de botones (>60% ancho), suelta el stick
    pad.feed_event(&touch_f(INPUT_TOUCH_DOWN, pad.stick_cx, pad.stick_cy - 50, 3), 430);
    pad.update(435);
    assert!(pad.stick_held);
    pad.feed_event(&touch_f(INPUT_TOUCH_MOVE, pad.buttons[0].cx, pad.buttons[0].cy, 3), 440);
    pad.update(445);
    assert!(!pad.stick_held);
    assert_eq!(pad.stick_x, 0);
}

#[test]
fn ui_multitouch_finger_isolation_and_keyboard_rollover() {
    let mut q = SignalQueue::new();
    let touch_f = |kind: u32, x: i32, y: i32, fid: u32| InputEvent {
        kind,
        x,
        y,
        key: 0,
        flags: fid,
    };

    // 1. Slider capturado por fid=1 ignora MOVE/UP del dedo fid=2
    let mut sld = Slider::new(1, Rect::new(0, 0, 240, 80), "Vol", 0, 100, 20, Role::Primary);
    assert!(sld.handle_touch(&touch_f(INPUT_TOUCH_DOWN, 120, 60, 1), &mut q));
    let v_after_down = sld.value;
    assert!(sld.dragging);
    // Dedo 2 se mueve y suelta en el extremo derecho: NO debe mover ni soltar el slider
    assert!(!sld.handle_touch(&touch_f(INPUT_TOUCH_MOVE, 230, 60, 2), &mut q));
    assert!(!sld.handle_touch(&touch_f(INPUT_TOUCH_UP, 230, 60, 2), &mut q));
    assert!(sld.dragging);
    assert_eq!(sld.value, v_after_down);
    // Dedo 1 sí suelta el slider
    assert!(sld.handle_touch(&touch_f(INPUT_TOUCH_UP, 120, 60, 1), &mut q));
    assert!(!sld.dragging);

    // 2. Keyboard key rollover con 2 pulgares (fid=1 y fid=2 superpuestos)
    let mut inp = TextInput::<32>::new(10, Rect::new(0, 0, 300, 60), "T", "", KbdLayout::Alpha);
    let mut kbd = Keyboard::new(20, Keyboard::default_rect(Rect::new(0, 0, 800, 1280)));
    kbd.open_for(&mut inp);
    let kr = kbd.rect;
    let k1_x = kr.x + 80;
    let k2_x = kr.x + kr.w - 160;
    let ky = kr.y + 160;

    // Pulgar 1 baja en tecla 1
    assert!(kbd.handle_input(&touch_f(INPUT_TOUCH_DOWN, k1_x, ky, 1), 100, &mut q));
    assert_eq!(kbd.len(), 0);
    // Antes de soltar pulgar 1, pulgar 2 baja en tecla 2 -> commitea tecla 1 inmediatamente
    assert!(kbd.handle_input(&touch_f(INPUT_TOUCH_DOWN, k2_x, ky, 2), 115, &mut q));
    assert_eq!(kbd.len(), 1);
    // Ahora se levanta pulgar 1 (fid=1 viejo) -> NO debe soltar ni commitear tecla 2 todavía
    assert!(kbd.handle_input(&touch_f(INPUT_TOUCH_UP, k1_x, ky, 1), 125, &mut q));
    assert_eq!(kbd.len(), 1);
    // Al levantar pulgar 2 (fid=2) -> commitea tecla 2
    assert!(kbd.handle_input(&touch_f(INPUT_TOUCH_UP, k2_x, ky, 2), 140, &mut q));
    assert_eq!(kbd.len(), 2);
}

#[test]
fn game_audio_mixer_and_fixed_timestep_loop() {
    use crate::game::audio::{AudioMixer, Wave};
    use crate::game::loop_ctl::{GameLoop, TIC_DOOM_US};

    let mut mixer = AudioMixer::new(22050);
    let mut buf = [0i16; 128];

    // Sin voces activas -> silencio exacto
    mixer.render(&mut buf);
    assert!(buf.iter().all(|&s| s == 0));

    // Efecto synth cuadrada paneado a la derecha -> genera energía y R > L
    mixer.play_sfx(Wave::Square, 440, 220, 50, 220, 100);
    mixer.render(&mut buf);
    let energy_l: i64 = buf.iter().step_by(2).map(|&s| (s as i64).abs()).sum();
    let energy_r: i64 = buf.iter().skip(1).step_by(2).map(|&s| (s as i64).abs()).sum();
    assert!(energy_r > 10_000);
    assert!(energy_r > energy_l * 2);

    // Sample DMX u8 sin signo
    static DMX: [u8; 32] = [255; 32];
    mixer.play_pcm_u8(&DMX, 11025, false, 200, 0);
    mixer.render(&mut buf);
    assert!(buf.iter().any(|&s| s != 0));

    // GameLoop 35 Hz: 2 tics exactos + clamp anti-spiral-of-death + contador FPS
    let mut gl = GameLoop::new(TIC_DOOM_US);
    gl.reset(1_000_000);
    assert_eq!(gl.begin_frame(1_000_000 + 2 * TIC_DOOM_US as u64), 2);
    assert_eq!(gl.tick_count, 2);
    // Salto gigante de 5 segundos -> clamped a max_steps (4)
    assert_eq!(gl.begin_frame(6_000_000), 4);
    assert_eq!(gl.fps, 2);
}
