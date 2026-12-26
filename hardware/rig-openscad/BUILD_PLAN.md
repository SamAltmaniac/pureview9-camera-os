# Nokia 9 PureView (`AOP_sprout`) — Modular 3D-Printed Cinema Rig Build Plan

![PureView 9 Modular Cinema Cage Rig Concept](pureview9_cinema_rig_concept.jpg)

A self-contained, untethered **computational cinema & light-field camera rig** engineered around the Nokia 9 PureView (`155.0 × 75.0 × 8.0 mm`). Solves the phone's three physical bottlenecks—**thermals, battery life, and internal storage**—while keeping all five ZEISS IMX386 lenses, ToF sensor, and P-OLED viewfinder fully accessible.

---

## 1. Design Architecture & Orientation

All optical and directional accessories align on the **`+Z` subject axis**, while the operator views the P-OLED screen on **`-Z`**:

| Axis / Zone | Mounted Hardware | Purpose |
|---|---|---|
| **`+Z` Left (Subject)** | 5× ZEISS lenses + ToF + Flash inside snap-on bayonet bezel | Accepts 52/58 mm ND filters (180° daylight shutter) or custom 5-lens polarization / spectral masks |
| **`+Z` Center-Top** | `1.5 mm` thermal pad → `50×50×10 mm` anodized heatsink + `40×10 mm` 5V fan | Pulls heat off the Snapdragon 845 + Light ASIC rear glass zone (**8–15°C** sustained temp drop) |
| **`+Z` Center-Bottom** | Captive **M.2 2230 NVMe + USB-C PD passthrough dock** | Direct USB 3.1 Gen 1 (`~300–400 MB/s`) capture of 4K HEVC, Gyroflow `.gcsv`, `.lri`, and future multi-sensor raw |
| **`+X` Right Edge** | Ergonomic handle housing **10,000 mAh PD power bank** + index shutter button | Powers phone + NVMe + 5V fan (~7W total → 4–5 hrs runtime) and balances the rig as a counterweight |
| **`+Y` Top Rail** | Dual ISO 518 cold shoes (forward-facing `+Z`) | Left: compact bi-color LED video light · Right: mini shotgun mic pointing **forward (`+Z`)** |
| **`-Y` Bottom Base** | Integrated 38 mm Arca-Swiss dovetail + `1/4"-20` brass insert | Instant tripod, monopod, or gimbal mounting |

---

## 2. Bill of Materials (BOM)

### Core Electronics & Thermal
| Item | Recommended Spec / Examples | Qty | Notes |
|---|---|---|---|
| **M.2 2230 NVMe + PD Dock** | Compact 10 Gbps M.2 2230 enclosure with built-in USB-C PD passthrough (e.g., Sharge Disk Plus, Hagibis MC100, Dockcase Pocket 2230 PD) — *or* slim 10 Gbps PD hub + M.2 2230 stick | 1 | Must support simultaneous USB Host (OTG) + PD Power Role Swap (`PR_SWAP`) |
| **M.2 2230 NVMe SSD** | 1 TB or 2 TB TLC M.2 2230 (e.g., WD SN740 / Sabrent Rocket 2230 / Corsair MP600 Mini) | 1 | Format `exFAT` (verify Android 10 mount before final assembly) |
| **USB-C Jumper Cable** | Short `10–15 cm` 90° right-angle **USB 3.2 Gen 2 (10 Gbps / 100W)** flexible flat/FPC cable | 1 | Avoid USB 2.0 charging-only cables (caps speed at 480 Mbps) |
| **Rear Aluminum Heatsink** | `50 × 50 × 10 mm` (or `60 × 40 × 10 mm`) black anodized extruded aluminum finned heatsink | 1 | Sits cleanly over Snapdragon 845 / Light ASIC zone beside lens ring |
| **Silicone Thermal Pad** | `1.5 mm` thick, `6–12 W/m·K` soft pad (e.g., Gelid GP-Extreme / Thermalright Odyssey) | 1 | Non-adhesive soft pad keeps the mod 100% reversible and glass-safe |
| **Quiet 5V Cooling Fan** | `40 × 40 × 10 mm` 5V fan (e.g., **Noctua NF-A4x10 5V**, 17.9 dBA, 0.25W) + USB-A power lead | 1 | Powered off dock's 5V USB port (or optional inline toggle switch) |
| **Power Bank / Battery** | Slim `10,000 mAh` USB-C PD (18–20W) power bank *or* Sony NP-F550/F750 battery + USB-C PD plate | 1 | 5V/3A (15W) runs phone (~3.5W) + NVMe (~2.5W) + fan (~0.3W) |
| **Bluetooth Shutter Trigger** | Compact Bluetooth HID shutter remote PCB (salvaged from a \$5 AB Shutter 3) | 1 | Mounts inside the top-front grip recess under the index finger |

### Accessories (Top Cold Shoes)
| Item | Recommended Spec / Examples | Qty | Notes |
|---|---|---|---|
| **Bi-Color LED Panel** | Compact square cold-shoe LED (e.g., Ulanzi VL49, SmallRig Vibe P96, Aputure MC) | 1 | Mounted on left (`-X`) cold shoe facing `+Z` |
| **Mini Shotgun Mic** | Compact cardioid cold-shoe mic (e.g., Rode VideoMicro / Deity V-Mic D4 Mini) + USB-C TRS/TRRS audio adapter on dock | 1 | Mounted on right (`+X`) cold shoe, **windscreen pointing forward (`+Z`)** |
| **Filter Adapter** | `52 mm` or `58 mm` variable ND filter (ND2–ND400) or magnetic filter ring | 1 | Snaps/bonds onto `filter_ring.stl` for 180° shutter angle in daylight |

### Mechanical Fasteners
| Item | Spec | Qty | Purpose |
|---|---|---|---|
| **M3 Heat-Set Brass Inserts** | `M3 × 5 mm` OD `4.6 mm` | 10 | Grip arms (2), fan mount (4), optional backplate/accessory points (4) |
| **M3 Socket Head Screws** | `M3 × 8 mm` & `M3 × 14 mm` black oxide or stainless | 10 | Secures side grip and 40 mm fan |
| **Tripod Insert** | `1/4"-20` brass heat-set or press-fit flanged insert | 1 | Bottom center Arca-Swiss base |
| **Thin EVA Foam Strips** | `0.5–1.0 mm` adhesive foam | 1 strip | Cushions phone rails inside cage to prevent scratches |

---

## 3. Pre-Print Hardware Validation Checklist (Do This First!)

Before printing the final tolerances, verify your exact USB-C dock + NVMe + power bank on the Nokia 9 PureView:

1. **Simultaneous OTG + Charging Check:**
   - Plug the **PD power bank → dock PD-in**, **NVMe SSD → dock**, and **dock → Nokia 9 PureView**.
   - Confirm in Android status / `adb shell dumpsys battery` that the phone shows **`USB/AC powered: true`** *and* the external NVMe appears under **Settings → Storage**.
2. **Filesystem & Write Speed Check:**
   - Format the NVMe as **`exFAT`** (fallback: `FAT32` if your stock Android 10 build doesn't mount `exFAT`; our app will segment clips at 3.8 GB on FAT32).
   - Confirm USB 3.1 SuperSpeed link (`~250–400 MB/s` sequential write, not USB 2.0 `~35 MB/s`).
3. **Measure Exact Enclosure & Battery Dimensions with Calipers:**
   - Measure your actual NVMe enclosure (`ssd_w`, `ssd_h`, `ssd_d`), power bank (`grip_w`, `grip_h`, `grip_d`), and heatsink (`hs_w`, `hs_h`) and update the variables at the top of [`pureview9_cage.scad`](pureview9_cage.scad).

---

## 4. 3D Printing Specifications

> **Thermal Warning:** **Do NOT print in PLA** (`Tg ≈ 55°C`)—the rear heatsink and NVMe enclosure will soften PLA during summer or long studio shoots.

- **Recommended Filament:** **PETG-CF** (carbon-fiber PETG — rigid, matte cinema finish, `Tg ≈ 80°C`), standard **PETG**, **ASA**, or **ABS** (`Tg ≈ 100°C`).
- **Nozzle / Layer Height:** `0.4 mm` hardened steel nozzle (required for CF filaments), `0.20 mm` layer height.
- **Perimeters / Infill:** `4 walls` (`1.6 mm`), `5 top/bottom layers`, `25–30% gyroid` infill.
- **Supports:** Tree supports (`touching buildplate only`) for the cold-shoe overhangs and USB-C slot.
- **Exporting STLs on NixOS:**
  ```bash
  # Preview full parametric assembly:
  nix shell nixpkgs#openscad -c openscad hardware/rig-openscad/pureview9_cage.scad

  # Export print-ready STLs:
  nix shell nixpkgs#openscad -c openscad -o cage_body.stl   -D 'part="cage"'        hardware/rig-openscad/pureview9_cage.scad
  nix shell nixpkgs#openscad -c openscad -o side_grip.stl   -D 'part="grip"'        hardware/rig-openscad/pureview9_cage.scad
  nix shell nixpkgs#openscad -c openscad -o filter_ring.stl -D 'part="filter_ring"' hardware/rig-openscad/pureview9_cage.scad
  ```

---

## 5. Step-by-Step Assembly

1. **Install Brass Inserts:** Press `M3` heat-set inserts into the cage's `+X` grip holes, the 4× `40 mm` fan tabs, and the `1/4"-20` brass insert into the bottom Arca-Swiss base.
2. **Line the Phone Pocket:** Apply thin `0.5 mm` EVA foam tape along the inside top/bottom rails so the Nokia 9 PureView slides in snug without rattling.
3. **Mount Thermal Stack:** Seat the `50 × 50 × 10 mm` heatsink in the rear window, place the `1.5 mm` silicone thermal pad on its phone-facing side (so it makes firm gentle contact with the rear glass when the phone is inserted), and bolt the `40 mm` Noctua 5V fan onto the outer heatsink face (exhausting outward or blowing onto fins).
4. **Mount NVMe Dock & Cable:** Snap the M.2 2230 NVMe + PD enclosure into the lower bay, plug in the short 90° 10 Gbps USB-C ribbon jumper into the phone's USB-C port, and route the 5V fan lead into the dock's auxiliary USB port.
5. **Attach Power Grip & Trigger:** Bolt `side_grip.stl` onto the `+X` edge with two `M3 × 14 mm` screws, seat the Bluetooth shutter button PCB in the top index-finger pocket, slide in the PD power bank, and plug its USB-C output into the dock's **PD-In** port.
6. **Attach Optics & Top Accessories:**
   - Snap `filter_ring.stl` over the 5-camera constellation (bond a 52/58 mm step-up ring if using threaded ND filters, or clip in custom 3-angle linear polarizer masks).
   - Slide the bi-color LED panel into the left (`-X`) cold shoe facing **`+Z`**.
   - Slide the mini shotgun mic into the right (`+X`) cold shoe with its **windscreen pointing forward (`+Z`)** and plug its audio output into the dock's USB-C audio dongle.

---

## 6. Software & Post-Processing Workflow

1. **Field Capture (Untethered):**
   - Phone boots straight into **PureView 9 Camera OS** (`OLED Blackout` optional once framed, or controlled via **iPhone `/remote` + Apple Watch Shortcuts** over hotspot / Bluetooth shutter grip).
   - Writes 4K30 100 Mbps HEVC `.mkv` + 200 Hz Gyroflow `.gcsv` + intercepted 5-camera `.lri` containers straight to the M.2 2230 NVMe SSD (0 bytes internal storage consumed).
2. **Studio Offload (NixOS + RTX 2000):**
   - Unplug the M.2 2230 NVMe dock from the rig and plug directly into your NixOS RTX 2000 laptop.
   - Run Gyroflow stabilization on `.mkv` + `.gcsv`, inspect/unpack `.lri` files (`pureview-lri-inspect` + upcoming CUDA L-RGB / 2D light-field pipelines in [`docs/ROADMAP_AND_ARCHITECTURE.md`](../../docs/ROADMAP_AND_ARCHITECTURE.md)), and grade in Darktable / DaVinci Resolve.
