// =============================================================================
// Nokia 9 PureView (AOP_sprout) — Parametric Modular Cinema Cage Rig (OpenSCAD)
// =============================================================================
// Print in PETG, PETG-CF, ASA, or ABS (NOT PLA — rear heatsink gets warm).
// Coordinate convention (Landscape orientation):
//   X : phone length (155.0 mm) — lenses on -X side, USB-C on +X side
//   Y : phone height ( 75.0 mm) — top rail on +Y, Arca-Swiss tripod base on -Y
//   Z : thickness    (  8.0 mm) — subject-facing 5-camera back is +Z; OLED screen is -Z
//       (Shotgun mic & LED panel on top cold shoes point toward +Z, matching the 5 lenses!)
//
// Render / export STL on NixOS:
//   nix shell nixpkgs#openscad -c openscad -o cage_body.stl -D 'part="cage"' pureview9_cage.scad
//   nix shell nixpkgs#openscad -c openscad -o side_grip.stl -D 'part="grip"' pureview9_cage.scad
//   nix shell nixpkgs#openscad -o filter_ring.stl -D 'part="filter_ring"' pureview9_cage.scad
// =============================================================================

part = "assembly"; // "assembly" | "cage" | "grip" | "filter_ring"

// --- Nokia 9 PureView Verified Dimensions (mm) + Print Clearance ---
phone_l = 155.0;
phone_h = 75.0;
phone_t = 8.0;
clearance = 0.4;

// --- Cage Structural Parameters ---
wall = 4.2;
bezel_lip = 2.5;
cage_depth = phone_t + 9.0; // encloses phone + rear backplate + thermal pad pocket

// --- 5-Camera Constellation Cutout (on +Z rear glass, -X side) ---
cam_center_x = -44.0;
cam_center_y = 1.0;
cam_cutout_d = 46.0;
filter_outer_d = 56.0; // snap-in / 52mm-58mm step-ring adapter bezel

// --- Rear Heatsink & 40mm Fan Pocket (Snapdragon 845 / Light ASIC hot zone) ---
hs_x = 14.0;
hs_y = 14.0;
hs_w = 52.0;
hs_h = 38.0;
fan_d = 40.5;
fan_hole_spacing = 32.0; // standard 40mm fan (Noctua NF-A4x10 5V) M3 pattern

// --- M.2 2230 NVMe + USB-C PD Dock Bay (adjust to your exact enclosure!) ---
ssd_x = 14.0;
ssd_y = -21.0;
ssd_w = 50.0;
ssd_h = 25.0;
ssd_d = 11.0;

// --- Ergonomic Side Power-Bank Grip (adjust cavity to your power bank!) ---
grip_offset_x = phone_l / 2 + wall + 26.0;
grip_w = 30.0;
grip_h = 92.0;
grip_d = 34.0;

$fn = 64;

module rounded_box(sx, sy, sz, r = 2.0) {
    hull() {
        for (dx = [-sx/2 + r, sx/2 - r])
            for (dy = [-sy/2 + r, sy/2 - r])
                translate([dx, dy, -sz/2])
                    cylinder(r = r, h = sz);
    }
}

module cold_shoe_slot() {
    // ISO 518 standard accessory cold shoe (open toward -Z so mic/LED slide in from operator side
    // and face +Z toward the subject)
    shoe_w = 18.8;
    shoe_l = 20.0;
    translate([0, 0, 0]) {
        difference() {
            rounded_box(shoe_w + 6.0, 6.0, shoe_l, r = 1.0);
            // Inner foot channel
            translate([0, -0.2, -1.5])
                cube([shoe_w, 2.6, shoe_l], center = true);
            // Top stem clearance slot
            translate([0, 2.0, -1.5])
                cube([12.8, 3.0, shoe_l], center = true);
        }
    }
}

module cage_body() {
    outer_l = phone_l + 2 * (wall + clearance);
    outer_h = phone_h + 2 * (wall + clearance);

    union() {
        difference() {
            // Main perimeter cage + rear thermal backplate
            translate([0, 0, 2.0])
                rounded_box(outer_l, outer_h, cage_depth, r = 4.0);

            // Inner phone pocket
            cube([phone_l + 2 * clearance, phone_h + 2 * clearance, phone_t + 2 * clearance], center = true);

            // Front OLED viewfinder full cutout (-Z)
            translate([0, 0, -cage_depth / 2])
                rounded_box(phone_l - 2 * bezel_lip, phone_h - 2 * bezel_lip, cage_depth, r = 3.0);

            // 5-Camera circular constellation cutout (+Z)
            translate([cam_center_x, cam_center_y, 0])
                cylinder(d = cam_cutout_d, h = cage_depth + 4.0);

            // Rear Heatsink + Thermal Pad window (+Z)
            translate([hs_x, hs_y, 0])
                rounded_box(hs_w, hs_h, cage_depth + 4.0, r = 2.0);

            // USB-C port & 90-degree flat ribbon jumper slot (+X edge)
            translate([phone_l / 2 + wall / 2, 0, 1.5])
                cube([wall + 6.0, 16.0, 10.0], center = true);

            // Power / Volume side buttons recess (top +Y edge of landscape phone)
            translate([-10.0, phone_h / 2 + wall / 2, 0])
                cube([46.0, wall + 4.0, 6.5], center = true);

            // M3 mounting holes for right-hand grip (+X edge)
            for (dy = [-24.0, 24.0])
                translate([outer_l / 2 - 4.0, dy, 2.0])
                    rotate([0, 90, 0])
                        cylinder(d = 3.2, h = 12.0, center = true);

            // Bottom 1/4"-20 heat-set insert bore (-Y center)
            translate([6.0, -outer_h / 2 - 1.0, 2.0])
                rotate([90, 0, 0])
                    cylinder(d = 8.2, h = 12.0, center = true);
        }

        // Captive M.2 2230 NVMe + PD Dock Cradle (+Z lower center)
        translate([ssd_x, ssd_y, cage_depth / 2 + ssd_d / 2 + 1.0]) {
            difference() {
                rounded_box(ssd_w + 5.0, ssd_h + 5.0, ssd_d + 2.0, r = 2.0);
                translate([0, 0, 1.5])
                    cube([ssd_w, ssd_h, ssd_d + 2.0], center = true);
                // USB-C cable exit cutout on +X side of SSD dock
                translate([ssd_w / 2 + 1.5, 0, 1.0])
                    cube([6.0, 14.0, ssd_d], center = true);
            }
        }

        // 40mm Fan Mounting Flange Tabs around heatsink window (+Z)
        translate([hs_x, hs_y, cage_depth / 2 + 1.0]) {
            for (fx = [-fan_hole_spacing / 2, fan_hole_spacing / 2])
                for (fy = [-fan_hole_spacing / 2, fan_hole_spacing / 2])
                    translate([fx, fy, 0])
                        difference() {
                            cylinder(d = 7.5, h = 3.0, center = true);
                            cylinder(d = 3.2, h = 5.0, center = true);
                        }
        }

        // Dual Top Cold Shoes (LED Light on -X, Forward-Facing Shotgun Mic on +X)
        translate([-44.0, outer_h / 2 + 2.8, 2.0]) cold_shoe_slot();
        translate([ 24.0, outer_h / 2 + 2.8, 2.0]) cold_shoe_slot();

        // Integrated Arca-Swiss 38mm Dovetail Base (-Y)
        translate([6.0, -outer_h / 2 - 4.0, 2.0])
            rounded_box(46.0, 8.0, 34.0, r = 1.5);
    }
}

module filter_ring() {
    // Snap-on 5-camera lens hood & filter adapter bezel (52mm/58mm ND or custom polarizer mask)
    difference() {
        cylinder(d = filter_outer_d, h = 11.0);
        translate([0, 0, -1.0])
            cylinder(d = cam_cutout_d + 1.0, h = 13.0);
    }
}

module side_grip() {
    outer_l = phone_l + 2 * (wall + clearance);
    union() {
        // Upper & lower bridge arms bolting into +X cage M3 inserts
        for (dy = [-24.0, 24.0]) {
            difference() {
                translate([outer_l / 2 + 11.0, dy, 2.0])
                    rounded_box(24.0, 11.0, 14.0, r = 2.0);
                translate([outer_l / 2 + 2.0, dy, 2.0])
                    rotate([0, 90, 0])
                        cylinder(d = 3.4, h = 12.0, center = true);
            }
        }

        // Ergonomic Handle + Power-Bank Cavity + Index Shutter Button Recess
        translate([grip_offset_x, -4.0, 2.0]) {
            difference() {
                rounded_box(grip_w, grip_h, grip_d, r = 8.0);
                // Hollow bay for slim power bank / BT trigger electronics
                translate([0, -4.0, 0])
                    rounded_box(grip_w - 6.0, grip_h - 14.0, grip_d - 6.0, r = 4.0);
                // Index-finger Bluetooth shutter button pocket on top (+Y)
                translate([0, grip_h / 2 - 1.5, 4.0])
                    rotate([90, 0, 0])
                        cylinder(d = 13.0, h = 6.0, center = true);
            }
        }
    }
}

// --- Part Selection ---
if (part == "assembly") {
    color([0.18, 0.20, 0.23]) cage_body();
    color([0.14, 0.15, 0.18]) side_grip();
    color([0.24, 0.27, 0.31]) translate([cam_center_x, cam_center_y, cage_depth / 2 + 1.5]) filter_ring();
    // Ghosted Nokia 9 PureView reference body
    %color([0.1, 0.2, 0.4, 0.5]) cube([phone_l, phone_h, phone_t], center = true);
} else if (part == "cage") {
    cage_body();
} else if (part == "grip") {
    side_grip();
} else if (part == "filter_ring") {
    filter_ring();
}
