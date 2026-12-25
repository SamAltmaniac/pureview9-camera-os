package main

import (
	"testing"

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
