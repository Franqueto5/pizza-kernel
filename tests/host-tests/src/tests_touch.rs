//! Pruebas de host sobre el módulo real `src/kernel/touch_tracker.rs` (Fase 39).
//!
//! Valida el comportamiento observado en silicio real del GSL3670 (`gsl3670_fw.bin`):
//! - Todos los dedos llegan con `id=0` y el chip reordena el array al entrar/salir otro dedo.
//! - Caso real de `raycast_demo`: stick + FIRE simultáneos, luego soltar stick sin afectar FIRE.
//! - Cruce de 2 dedos con trayectoria lineal (predicción por velocidad).
//! - Salto > `TRACKER_MAX_STEP_PX`: debe emitir `Up` del viejo + `Down` del nuevo con ID distinto.
//! - 5 dedos simultáneos y deadband anti-jitter en `TouchDiffer`.

use crate::kernel::touch_tracker::{
    MAX_TOUCH_POINTS, TouchDiffEvent, TouchDiffKind, TouchDiffer, TouchTracker,
};

#[test]
fn gsl3670_stick_and_fire_reordered_then_release_stick() {
    let mut tracker = TouchTracker::new();
    let mut differ = TouchDiffer::new();
    let mut out = [TouchDiffEvent::ZERO; MAX_TOUCH_POINTS * 2];

    // Frame 1: Dedo 1 en zona stick (150, 650)
    let (pts, cnt) = tracker.update(&[(150, 650)]);
    assert_eq!(cnt, 1);
    let stick_id = pts[0].id;
    assert_ne!(stick_id, 0);

    let mapped = [(pts[0].id, pts[0].x as i32, pts[0].y as i32)];
    let n = differ.diff(&mapped, &mut out);
    assert_eq!(n, 1);
    assert_eq!(out[0].kind, TouchDiffKind::Down);
    assert_eq!(out[0].id, stick_id);

    // Frame 2: Entra Dedo 2 en FIRE (1150, 680) y GSL3670 lo coloca PRIMERO en `points[0]`
    // desplazando el stick a `points[1]` (exactamente lo observado en `touch live`).
    let (pts, cnt) = tracker.update(&[(1150, 680), (153, 648)]);
    assert_eq!(cnt, 2);
    let s_pt = pts[..2].iter().find(|p| p.x < 300).unwrap();
    let f_pt = pts[..2].iter().find(|p| p.x > 1000).unwrap();
    assert_eq!(s_pt.id, stick_id, "el stick debe conservar su ID aunque GSL3670 reordene");
    assert_ne!(f_pt.id, stick_id, "FIRE debe recibir un ID distinto");
    let fire_id = f_pt.id;

    let mapped = [
        (pts[0].id, pts[0].x as i32, pts[0].y as i32),
        (pts[1].id, pts[1].x as i32, pts[1].y as i32),
    ];
    let n = differ.diff(&mapped, &mut out);
    assert!(out[..n].iter().any(|e| e.kind == TouchDiffKind::Down && e.id == fire_id));
    assert!(out[..n].iter().any(|e| e.kind == TouchDiffKind::Move && e.id == stick_id));

    // Frame 3: Soltar el stick dejando apretado FIRE (solo queda 1 punto en (1149, 681))
    let (pts, cnt) = tracker.update(&[(1149, 681)]);
    assert_eq!(cnt, 1);
    assert_eq!(pts[0].id, fire_id, "FIRE no puede heredar el ID del stick soltado");

    let mapped = [(pts[0].id, pts[0].x as i32, pts[0].y as i32)];
    let n = differ.diff(&mapped, &mut out);
    // El stick recibe TouchUp inmediato; FIRE se movió solo 1 px (< deadband=2) -> 0 ruido
    assert_eq!(n, 1);
    assert_eq!(out[0].kind, TouchDiffKind::Up);
    assert_eq!(out[0].id, stick_id);

    // Frame 4: Soltar FIRE -> count = 0 -> TouchUp de FIRE
    let (_, cnt) = tracker.update(&[]);
    assert_eq!(cnt, 0);
    let n = differ.diff(&[], &mut out);
    assert_eq!(n, 1);
    assert_eq!(out[0].kind, TouchDiffKind::Up);
    assert_eq!(out[0].id, fire_id);
}

#[test]
fn velocity_prediction_preserves_ids_when_two_fingers_cross() {
    let mut tracker = TouchTracker::new();

    // Dedo A va hacia la derecha (x=200 -> 260 -> 320 -> 380) en y=400
    // Dedo B va hacia la izquierda (x=400 -> 340 -> 280 -> 220) en y=410
    let (p0, _) = tracker.update(&[(200, 400), (400, 410)]);
    let id_a = p0[..2].iter().find(|p| p.x == 200).unwrap().id;
    let id_b = p0[..2].iter().find(|p| p.x == 400).unwrap().id;

    let (p1, _) = tracker.update(&[(260, 400), (340, 410)]);
    assert_eq!(p1[..2].iter().find(|p| p.x == 260).unwrap().id, id_a);
    assert_eq!(p1[..2].iter().find(|p| p.x == 340).unwrap().id, id_b);

    // En el cruce: pred_A = 260 + 30 = 290 (más cerca de 320 que de 280? ojo: 320-290=30, 280-290=-10;
    // probemos un cruce donde los dos pasan de largo en 1 frame: A en 330, B en 270 ->
    // pred_A = 290 (d2 a 330 = 1600, a 270 = 400), pred_B = 310 (d2 a 270 = 1600, a 330 = 400).
    // Con velocidad 80 px/frame, el coste global de continuar recto vs rebotar favorece la recta!
    let (p2, _) = tracker.update(&[(310, 400), (290, 410)]);
    assert_eq!(p2[..2].iter().find(|p| p.x == 310).unwrap().id, id_a);
    assert_eq!(p2[..2].iter().find(|p| p.x == 290).unwrap().id, id_b);

    // Tras cruzarse: A sigue a 360, B sigue a 240
    let (p3, _) = tracker.update(&[(240, 410), (360, 400)]);
    assert_eq!(p3[..2].iter().find(|p| p.x == 360).unwrap().id, id_a);
    assert_eq!(p3[..2].iter().find(|p| p.x == 240).unwrap().id, id_b);
}

#[test]
fn teleport_above_gate_splits_into_up_and_new_down() {
    let mut tracker = TouchTracker::new();
    let mut differ = TouchDiffer::new();
    let mut out = [TouchDiffEvent::ZERO; MAX_TOUCH_POINTS * 2];

    let (p0, _) = tracker.update(&[(100, 100)]);
    let old_id = p0[0].id;
    let n = differ.diff(&[(old_id, 100, 100)], &mut out);
    assert_eq!(n, 1);
    assert_eq!(out[0].kind, TouchDiffKind::Down);

    // Dedo desaparece en (100, 100) y en el mismo frame aparece otro en (700, 900) (> 180 px)
    let (p1, cnt) = tracker.update(&[(700, 900)]);
    assert_eq!(cnt, 1);
    let new_id = p1[0].id;
    assert_ne!(new_id, old_id, "salto > gate debe asignar nuevo ID");

    let n = differ.diff(&[(new_id, 700, 900)], &mut out);
    assert_eq!(n, 2);
    // Up siempre precede a Down
    assert_eq!(out[0], TouchDiffEvent { kind: TouchDiffKind::Up, x: 100, y: 100, id: old_id });
    assert_eq!(out[1], TouchDiffEvent { kind: TouchDiffKind::Down, x: 700, y: 900, id: new_id });
}

#[test]
fn tracks_five_simultaneous_fingers_and_deadband_filters_jitter() {
    let mut tracker = TouchTracker::new();
    let mut differ = TouchDiffer::new();
    let mut out = [TouchDiffEvent::ZERO; MAX_TOUCH_POINTS * 2];

    let initial = [(50, 100), (200, 300), (400, 500), (600, 700), (750, 1100)];
    let (p0, cnt) = tracker.update(&initial);
    assert_eq!(cnt, 5);
    let mut mapped0 = [(0u8, 0i32, 0i32); 5];
    for i in 0..5 {
        mapped0[i] = (p0[i].id, p0[i].x as i32, p0[i].y as i32);
    }
    let n = differ.diff(&mapped0, &mut out);
    assert_eq!(n, 5);
    assert!(out[..5].iter().all(|e| e.kind == TouchDiffKind::Down));

    // Jitter de ±1 px (< MOVE_DEADBAND_PX=2) en orden invertido -> 0 eventos Move
    let jittered = [(751, 1099), (599, 701), (401, 500), (200, 299), (51, 101)];
    let (p1, cnt) = tracker.update(&jittered);
    assert_eq!(cnt, 5);
    let mut mapped1 = [(0u8, 0i32, 0i32); 5];
    for i in 0..5 {
        mapped1[i] = (p1[i].id, p1[i].x as i32, p1[i].y as i32);
    }
    let n = differ.diff(&mapped1, &mut out);
    assert_eq!(n, 0, "micro-jitter de ±1 px no debe spamear TouchMove");

    // Todos los IDs se preservaron pese a invertir el orden del array
    for i in 0..5 {
        assert!(p1.iter().any(|p| p.id == p0[i].id));
    }
}
