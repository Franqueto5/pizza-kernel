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
