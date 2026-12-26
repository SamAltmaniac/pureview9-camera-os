package main

import (
	"bytes"
	"encoding/binary"
	"errors"
	"net"
	"testing"
	"time"

	"github.com/charmbracelet/lipgloss"
)

func TestResponsiveXMonadLayouts(t *testing.T) {
	state := NewStudioState(cliConfig{
		profile:    "usb-studio",
		port:       9095,
		remotePort: 8088,
		rawOutDir:  "./StudioCaptures/raw",
	})
	state.Log("HAL :: Cam 0 ready (RAW16+PV9S LIVE)")
	state.Log("ARCHIVE STARTED -> StudioCaptures/PV9_test.mkv")
	state.statusJSON["sensors"] = map[string]any{
		"headingDeg":       142.0,
		"pitchDeg":         1.5,
		"rollDeg":          -0.4,
		"deltaAltitudeM":   0.3,
		"lux":              420.0,
		"magDeltaUt":       245.0,
		"magAccessorySlot": "POS_Z",
		"isStationary":     true,
	}

	sizes := []struct {
		name string
		w, h int
	}{
		{"ultrawide", 180, 45},
		{"standard", 104, 32},
		{"xmonad_right_tall", 72, 36},
		{"xmonad_narrow_stack", 52, 28},
		{"xmonad_short_split", 120, 16},
		{"tiny_guard", 30, 8},
	}

	for _, tc := range sizes {
		m := tuiModel{state: state, width: tc.w, height: tc.h, tick: 4}
		out := m.View()
		if out == "" {
			t.Fatalf("%s: empty view", tc.name)
		}
		if gotW := lipgloss.Width(out); gotW > tc.w {
			t.Errorf("%s (%dx%d): rendered width %d exceeds viewport %d", tc.name, tc.w, tc.h, gotW, tc.w)
		}
		if gotH := lipgloss.Height(out); gotH > tc.h {
			t.Errorf("%s (%dx%d): rendered height %d exceeds viewport %d", tc.name, tc.w, tc.h, gotH, tc.h)
		}
	}
}

func TestReadPV9SPacketConnLargeSlowPayload(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	// 1. Clean idle timeout when 0 bytes arrive
	if _, err := readPV9SPacketConn(client, 40*time.Millisecond); !errors.Is(err, errIdleTimeout) {
		t.Fatalf("expected errIdleTimeout, got %v", err)
	}

	// 2. Slow multi-chunk LRI packet taking longer than the 40ms idle timeout must succeed intact
	payload := bytes.Repeat([]byte{0x4C, 0x45, 0x4C, 0x52, 0xAA, 0x55, 0x11, 0x22}, 128*1024) // 1 MB
	go func() {
		var hdr [pv9sHeaderSize]byte
		copy(hdr[0:4], pv9sMagic)
		hdr[4] = pv9sVersion
		hdr[5] = typeLightLri
		binary.BigEndian.PutUint64(hdr[8:16], 123456789)
		binary.BigEndian.PutUint32(hdr[16:20], uint32(len(payload)))
		binary.BigEndian.PutUint32(hdr[20:24], 7)
		_, _ = server.Write(hdr[:])
		// Drip payload across chunks spanning >100ms (> 40ms idleTimeout)
		step := len(payload) / 4
		for i := 0; i < len(payload); i += step {
			time.Sleep(30 * time.Millisecond)
			end := i + step
			if end > len(payload) {
				end = len(payload)
			}
			_, _ = server.Write(payload[i:end])
		}
	}()

	pkt, err := readPV9SPacketConn(client, 40*time.Millisecond)
	if err != nil {
		t.Fatalf("slow large LRI packet failed: %v", err)
	}
	if pkt.Type != typeLightLri || len(pkt.Payload) != len(payload) || !bytes.Equal(pkt.Payload, payload) {
		t.Fatalf("payload mismatch: type=%d len=%d", pkt.Type, len(pkt.Payload))
	}
}
