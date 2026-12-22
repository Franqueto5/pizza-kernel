#!/usr/bin/env python3
"""
usb_sender.py — Emisor de datos en tiempo real por USB-Serial para plotter.cpp (pizza-kernel Fase 16B)

Requisitos:
    pip install pyserial

Ejemplos de uso (Windows COM4, ahora con ring RX de 4 KiB en "usb_serial"):
    py usb_sender.py --port COM4 --mode multi --channels 3 --rate 100
    py usb_sender.py --port COM4 --mode ecg --channels 2 --rate 120
    py usb_sender.py --port COM4 --mode csv --csv datos.csv --rate 60 --loop
    py usb_sender.py --port COM4 --launch --mode multi --channels 3 --rate 100
"""

import argparse
import csv
import math
import struct
import sys
import time
from typing import Iterable, List

try:
    import serial
except ImportError:
    serial = None

SYNC_BYTES = b"\xAA\x55"
MAX_CHANNELS = 4


def encode_sample_frame(values: List[float]) -> bytes:
    """
    Codifica de 1 a 4 valores flotantes en una trama binaria compacta (6..12 bytes):
      [0xAA][0x55][HDR][int16_le * N][CHK]
    Cada valor se escala por 100 (resolución 0.01, rango -327.68 .. +327.67).
    """
    n = max(1, min(MAX_CHANNELS, len(values)))
    hdr = n & 0x07  # cmd = 0 (muestra)
    raw_ints = []
    for v in values[:n]:
        scaled = int(round(v * 100.0))
        scaled = max(-32768, min(32767, scaled))
        raw_ints.append(scaled)

    payload = struct.pack(f"<{n}h", *raw_ints)
    xor_acc = hdr
    for b in payload:
        xor_acc ^= b
    chk = xor_acc ^ 0x5A
    return SYNC_BYTES + bytes([hdr]) + payload + bytes([chk])


def encode_clear_frame() -> bytes:
    """Codifica el comando CLEAR (cmd=1, 4 bytes totales)."""
    hdr = 1 << 3
    chk = hdr ^ 0x5A
    return SYNC_BYTES + bytes([hdr, chk])


def open_serial_no_reset(port: str, baud: int) -> "serial.Serial":
    """Abre el puerto serie sin togglear DTR/RTS para evitar resetear el ESP32-P4 en Windows."""
    ser = serial.Serial()
    ser.port = port
    ser.baudrate = baud
    ser.timeout = 0.05
    ser.write_timeout = 0.5
    ser.dsrdtr = False
    ser.rtscts = False
    ser.dtr = False
    ser.rts = False
    ser.open()
    return ser


def gen_sine(t: float, channels: int) -> List[float]:
    return [50.0 * math.sin(2.0 * math.pi * 0.8 * t + i * 1.2) for i in range(channels)]


def gen_multi(t: float, channels: int) -> List[float]:
    out = [
        60.0 * math.sin(2.0 * math.pi * 1.0 * t) + 15.0 * math.sin(2.0 * math.pi * 3.5 * t),
        45.0 * math.cos(2.0 * math.pi * 0.55 * t),
        35.0 * (1.0 if math.sin(2.0 * math.pi * 0.7 * t) >= 0 else -1.0),
        40.0 * ((t * 0.8) % 2.0 - 1.0),
    ]
    return out[:channels]


def gen_square(t: float, channels: int) -> List[float]:
    return [
        (40.0 + 15.0 * i) * (1.0 if math.sin(2.0 * math.pi * (0.6 + 0.2 * i) * t) >= 0 else -1.0)
        for i in range(channels)
    ]


def gen_ecg(t: float, channels: int) -> List[float]:
    """Pulso sintético tipo ECG + onda respiratoria opcional en CH2."""
    phase = (t * 1.2) % 1.0  # ~72 BPM
    v = (
        10.0 * math.exp(-((phase - 0.18) / 0.028) ** 2)   # P
        - 12.0 * math.exp(-((phase - 0.28) / 0.010) ** 2) # Q
        + 95.0 * math.exp(-((phase - 0.30) / 0.012) ** 2) # R
        - 22.0 * math.exp(-((phase - 0.33) / 0.012) ** 2) # S
        + 24.0 * math.exp(-((phase - 0.52) / 0.055) ** 2) # T
    )
    out = [v, 25.0 * math.sin(2.0 * math.pi * 0.25 * t), 0.0, 0.0]
    return out[:channels]


def iter_csv(path: str, channels: int, loop: bool) -> Iterable[List[float]]:
    while True:
        with open(path, "r", encoding="utf-8-sig", newline="") as f:
            reader = csv.reader(f)
            for row in reader:
                vals = []
                for cell in row:
                    cell = cell.strip()
                    if not cell:
                        continue
                    try:
                        vals.append(float(cell))
                    except ValueError:
                        vals = []
                        break
                if vals:
                    yield vals[:channels]
        if not loop:
            break


def iter_stdin(channels: int) -> Iterable[List[float]]:
    print("Ingresá valores separados por coma o espacio (Ctrl+C para salir):", file=sys.stderr)
    for line in sys.stdin:
        parts = line.replace(",", " ").split()
        vals = []
        for p in parts[:channels]:
            try:
                vals.append(float(p))
            except ValueError:
                pass
        if vals:
            yield vals


def main() -> int:
    ap = argparse.ArgumentParser(
        description="Envía muestras en tiempo real a plotter.cpp por usb_serial (pizza-kernel)."
    )
    ap.add_argument("--port", default="COM4", help="Puerto serie (ej. COM4 o /dev/ttyACM0)")
    ap.add_argument("--baud", type=int, default=115200, help="Baudrate (default: 115200)")
    ap.add_argument("--rate", type=float, default=100.0,
                    help="Muestras por segundo (default: 100 Hz; soporta 250+ Hz con usb_serial)")
    ap.add_argument("--mode", choices=["sine", "multi", "square", "ecg", "csv", "stdin"],
                    default="multi", help="Fuente de datos")
    ap.add_argument("--channels", type=int, default=3, choices=[1, 2, 3, 4],
                    help="Cantidad de canales (1..4)")
    ap.add_argument("--csv", dest="csv_path", default=None, help="Archivo CSV para --mode csv")
    ap.add_argument("--loop", action="store_true", help="Repetir CSV indefinidamente")
    ap.add_argument("--launch", action="store_true",
                    help="Envía 'bin plotter\\r\\n' antes de empezar a transmitir")
    ap.add_argument("--quit-on-exit", action="store_true",
                    help="Envía 'q' al salir con Ctrl+C para cerrar la graficadora en el reTerminal")
    args = ap.parse_args()

    if serial is None:
        print("Error: falta pyserial. Instalalo con: pip install pyserial", file=sys.stderr)
        return 1

    if args.mode == "csv" and not args.csv_path:
        print("Error: --mode csv requiere --csv <ruta_archivo>", file=sys.stderr)
        return 1

    period = 1.0 / max(1.0, args.rate)
    print(f"Abriendo {args.port} @ {args.baud} bps | modo={args.mode} | ch={args.channels} | {args.rate:.1f} Hz")

    with open_serial_no_reset(args.port, args.baud) as ser:
        if args.launch:
            print("Lanzando 'bin plotter' en la consola...")
            ser.write(b"bin plotter\r\n")
            ser.flush()
            time.sleep(0.8)

        ser.write(encode_clear_frame())
        ser.flush()

        sent = 0
        t0 = time.perf_counter()

        try:
            if args.mode == "csv":
                for vals in iter_csv(args.csv_path, args.channels, args.loop):
                    ser.write(encode_sample_frame(vals))
                    sent += 1
                    if sent % max(1, int(args.rate)) == 0:
                        ser.flush()
                        print(f"\r[TX {sent:6d}] vals={[round(v, 2) for v in vals]}   ", end="", flush=True)
                    time.sleep(period)
            elif args.mode == "stdin":
                for vals in iter_stdin(args.channels):
                    ser.write(encode_sample_frame(vals))
                    ser.flush()
                    sent += 1
                    print(f"[TX {sent}] {vals}")
            else:
                gens = {
                    "sine": gen_sine,
                    "multi": gen_multi,
                    "square": gen_square,
                    "ecg": gen_ecg,
                }
                gen_fn = gens[args.mode]
                next_tick = time.perf_counter()
                while True:
                    t = time.perf_counter() - t0
                    vals = gen_fn(t, args.channels)
                    ser.write(encode_sample_frame(vals))
                    sent += 1
                    if sent % max(1, int(args.rate)) == 0:
                        ser.flush()
                        print(f"\r[TX {sent:6d}] t={t:6.1f}s vals={[round(v, 2) for v in vals]}   ",
                              end="", flush=True)
                    next_tick += period
                    dt = next_tick - time.perf_counter()
                    if dt > 0:
                        time.sleep(dt)
                    else:
                        next_tick = time.perf_counter()
        except KeyboardInterrupt:
            print(f"\nDetenido tras enviar {sent} tramas.")
            if args.quit_on_exit:
                ser.write(b"q")
                ser.flush()

    return 0


if __name__ == "__main__":
    raise SystemExit(main())