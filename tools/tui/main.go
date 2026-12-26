package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"math"
	"net"
	"net/http"
	"os"
	"strings"
	"sync"
	"time"

	tea "github.com/charmbracelet/bubbletea"
	"github.com/charmbracelet/lipgloss"
)

var (
	// Cyberpunk 2077 / Night City Truecolor Palette
	colCyan    = lipgloss.Color("#00F0FF")
	colMagenta = lipgloss.Color("#FF006E")
	colYellow  = lipgloss.Color("#FFE600")
	colGreen   = lipgloss.Color("#00FF9F")
	colRed     = lipgloss.Color("#FF2A55")
	colViolet  = lipgloss.Color("#BD00FF")
	colDim     = lipgloss.Color("#6C7A89")
	colWhite   = lipgloss.Color("#EEF4FF")
	colBgDark  = lipgloss.Color("#0B0E17")
	colAmber   = lipgloss.Color("#FF9E00")

	styleTitleBadge = lipgloss.NewStyle().
			Bold(true).
			Foreground(colBgDark).
			Background(colCyan).
			Padding(0, 1)

	styleRecBadge = lipgloss.NewStyle().
			Bold(true).
			Foreground(colWhite).
			Background(colRed).
			Padding(0, 1)

	styleArmedBadge = lipgloss.NewStyle().
			Bold(true).
			Foreground(colBgDark).
			Background(colAmber).
			Padding(0, 1)

	styleClockBadge = lipgloss.NewStyle().
			Bold(true).
			Foreground(colBgDark).
			Background(colMagenta).
			Padding(0, 1)

	styleKeycapYellow = lipgloss.NewStyle().
				Bold(true).
				Foreground(colBgDark).
				Background(colYellow).
				Padding(0, 1)

	styleKeycapCyan = lipgloss.NewStyle().
			Bold(true).
			Foreground(colBgDark).
			Background(colCyan).
			Padding(0, 1)

	styleLabel = lipgloss.NewStyle().Foreground(colDim)
	styleVal   = lipgloss.NewStyle().Bold(true).Foreground(colWhite)
	styleCyan  = lipgloss.NewStyle().Bold(true).Foreground(colCyan)
	styleMag   = lipgloss.NewStyle().Bold(true).Foreground(colMagenta)
	styleGreen = lipgloss.NewStyle().Bold(true).Foreground(colGreen)
	styleYel   = lipgloss.NewStyle().Bold(true).Foreground(colYellow)
	styleRed   = lipgloss.NewStyle().Bold(true).Foreground(colRed)
	styleVio   = lipgloss.NewStyle().Bold(true).Foreground(colViolet)
)

var (
	sparkRunes  = []rune(" ▁▂▃▄▅▆▇█")
	isoCycle    = []int{0, 100, 200, 400, 800, 1600, 3200}
	shutterOpts = []struct {
		Label string
		Ns    int64
	}{
		{"AUTO", 0},
		{"1/1000", 1_000_000},
		{"1/250", 4_000_000},
		{"1/60", 16_666_667},
		{"1/30", 33_333_333},
		{"1/15", 66_666_667},
		{"1/4s", 250_000_000},
		{"1s", 1_000_000_000},
	}
	engineCycle = []string{"LIGHT_5CAM_DIRECT", "FAST_CAMERA2_PRO", "HYBRID_STOCK_5CAM"}
	presetCycle = []string{"FUSION_5CAM", "MONO_3CAM", "DEPTH_1200", "NONE"}

	recPresetOrder = []string{
		"cinema-4k-gyro",
		"webcam-1080p60-eis",
		"handheld-wifi-eis",
		"scanner-5cam-3d",
		"monochrome-raw-studio",
		"lowlight-longrange",
		"security-night-close",
	}
	recPresets = map[string]struct {
		Transport  string
		Blackout   bool
		RawOffload bool
		EIS        bool
		Width      int
		Height     int
		FPS        int
		Bitrate    int
		Label      string
	}{
		"cinema-4k-gyro":        {"usb-studio", true, true, false, 0, 0, 0, 0, "4K30 Cinema (Gyroflow)"},
		"webcam-1080p60-eis":    {"usb-1080p60", true, false, true, 0, 0, 0, 0, "1080p60 Webcam (EIS)"},
		"handheld-wifi-eis":     {"wifi-5g", false, false, true, 0, 0, 0, 0, "5GHz Handheld (EIS)"},
		"scanner-5cam-3d":       {"usb-studio", false, true, false, 0, 0, 0, 0, "5-Cam 3D Scanner"},
		"monochrome-raw-studio": {"usb-studio", false, true, false, 0, 0, 0, 0, "Fine-Art 3x Mono"},
		"lowlight-longrange":    {"wifi-safe", false, false, false, 0, 0, 0, 0, "Low-Light / Safe RF"},
		"security-night-close":  {"usb-studio", true, true, false, 1920, 1080, 24, 18, "Night Security / Blair Witch (Close)"},
	}
)

type cliConfig struct {
	preset      string
	eis         bool
	profile     string
	usb         bool
	host        string
	port        int
	controlPort int
	codec       string
	width       int
	height      int
	fps         int
	bitrate     int
	noAutoStart bool
	autoRecord  bool
	blackout    bool
	rawOffload  bool
	hwdec       string
	noMonitor   bool
	v4l2        string
	recordDir   string
	rawOutDir   string
	remotePort  int
}

type StudioState struct {
	mu sync.RWMutex

	cfg          cliConfig
	prof         TransportProfile
	useUSB       bool
	host         string
	streamPort   int
	controlPort  int
	streaming    bool
	blackout     bool
	rawOffload   bool
	monitorOn    bool
	connected    bool
	videoFrames  int64
	rawSaved     int64
	lriSaved     int64
	totalBytes   int64
	currentMbps  float64
	currentFPS   float64
	mbpsHistory  []float64
	logs         []string
	statusJSON   map[string]any
	lastScanPose map[string]any
	httpClient   *http.Client
	sinks        *SinkManager
	remoteProxy  *http.Server
	cancel       context.CancelFunc
	lastSampleT  time.Time
	lastBytes    int64
	lastFrames   int64
}

func NewStudioState(cfg cliConfig) *StudioState {
	prof := transportProfiles[cfg.profile]
	useUSB := cfg.usb || (prof.USB && cfg.host == "")
	host := cfg.host
	if host == "" && useUSB {
		host = "127.0.0.1"
	}
	if cfg.codec != "" {
		prof.Codec = cfg.codec
	}
	if cfg.width > 0 {
		prof.Width = cfg.width
	}
	if cfg.height > 0 {
		prof.Height = cfg.height
	}
	if cfg.fps > 0 {
		prof.FPS = cfg.fps
	}
	if cfg.bitrate > 0 {
		prof.Bitrate = cfg.bitrate
	}
	hist := make([]float64, 48)
	return &StudioState{
		cfg:         cfg,
		prof:        prof,
		useUSB:      useUSB,
		host:        host,
		streamPort:  cfg.port,
		controlPort: cfg.controlPort,
		streaming:   !cfg.noAutoStart,
		blackout:    cfg.blackout,
		rawOffload:  cfg.rawOffload,
		monitorOn:   !cfg.noMonitor,
		mbpsHistory: hist,
		logs:        make([]string, 0, 200),
		statusJSON:  map[string]any{},
		httpClient:  &http.Client{Timeout: 4 * time.Second},
		lastSampleT: time.Now(),
	}
}

func (s *StudioState) Log(msg string) {
	line := fmt.Sprintf("[%s] %s", time.Now().Format("15:04:05"), msg)
	s.mu.Lock()
	defer s.mu.Unlock()
	s.logs = append(s.logs, line)
	if len(s.logs) > 200 {
		s.logs = s.logs[len(s.logs)-200:]
	}
}

func (s *StudioState) controlURL(path string) string {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return fmt.Sprintf("http://%s:%d%s", s.host, s.controlPort, path)
}

func (s *StudioState) Start(ctx context.Context) {
	ctx, cancel := context.WithCancel(ctx)
	s.cancel = cancel

	if s.useUSB {
		sp, err1 := adbForwardWithFallback(s.cfg.port, s.cfg.port, s.Log)
		cp, err2 := adbForwardWithFallback(s.cfg.controlPort, s.cfg.controlPort, s.Log)
		if err1 != nil {
			s.Log("ADB STREAM ERR: " + err1.Error())
		} else {
			s.mu.Lock()
			s.streamPort = sp
			s.mu.Unlock()
		}
		if err2 != nil {
			s.Log("ADB CTRL ERR: " + err2.Error())
		} else {
			s.mu.Lock()
			s.controlPort = cp
			s.mu.Unlock()
		}
		if err1 == nil && err2 == nil {
			s.Log(fmt.Sprintf("USB-C TUNNEL LOCKED :: :%d (PV9S) / :%d (CTRL)", sp, cp))
		}
	}

	if s.cfg.remotePort > 0 {
		s.mu.RLock()
		h, cp := s.host, s.controlPort
		s.mu.RUnlock()
		srv, err := startRemoteProxy(s.cfg.remotePort, h, cp, s.Log, func() (bool, string) {
			s.ToggleClipRecord()
			rec, armed, elapsed, fname, _ := s.sinks.RecordingStatus()
			if rec || armed {
				return true, fmt.Sprintf("CLIP %s", fname)
			}
			return false, fmt.Sprintf("SAVED %s (%s)", fname, formatDurationClock(elapsed))
		})
		if err != nil {
			s.Log("REMOTE BRIDGE ERR: " + err.Error())
		} else {
			s.remoteProxy = srv
		}
	}

	s.sinks = NewSinkManager(
		s.prof.Codec, s.cfg.hwdec, s.monitorOn,
		s.cfg.v4l2, s.cfg.recordDir, s.cfg.rawOutDir, s.Log,
	)

	if s.cfg.autoRecord {
		s.sinks.StartRecording()
	}

	go func() {
		if s.cfg.preset != "" {
			s.ApplyRecordingPreset(s.cfg.preset)
		} else if s.cfg.eis {
			s.patchSetting(map[string]any{"videoStabilization": true}, "IN-CAM EIS ON")
		}
		if s.streaming || s.cfg.autoRecord {
			s.ApplyTether(true)
		}
	}()

	go s.streamLoop(ctx)
	go s.pollLoop(ctx)
}

func (s *StudioState) ApplyTether(wantStream bool) {
	s.mu.Lock()
	s.streaming = wantStream
	p := s.prof
	blk := s.blackout
	raw := s.rawOffload
	s.mu.Unlock()

	payload := map[string]any{
		"profile":         p.ID,
		"videoStreaming":  wantStream,
		"codec":           p.Codec,
		"width":           p.Width,
		"height":          p.Height,
		"fps":             p.FPS,
		"bitrateMbps":     p.Bitrate,
		"adaptiveBitrate": p.Adaptive,
		"rawOffloadOnly":  raw,
		"oledBlackout":    blk,
	}
	if _, err := httpJSON(s.httpClient, http.MethodPost, s.controlURL("/api/tether"), payload); err != nil {
		s.Log("CTRL ERR /api/tether: " + err.Error())
		return
	}
	mode := "STANDBY"
	if wantStream {
		mode = "LIVE"
	}
	s.Log(fmt.Sprintf("SENSOR-HEAD -> %s [%s %dx%d@%d %dM]", mode, p.ID, p.Width, p.Height, p.FPS, p.Bitrate))
}

func (s *StudioState) FireShutter() {
	if _, err := httpJSON(s.httpClient, http.MethodPost, s.controlURL("/api/capture"), map[string]any{}); err != nil {
		s.Log("SHUTTER ERR: " + err.Error())
		return
	}
	s.Log("SHUTTER TRIGGERED -> CAPTURE REQUEST SENT")
}

func (s *StudioState) ToggleClipRecord() {
	if s.sinks == nil {
		return
	}
	started := s.sinks.ToggleRecording()
	if started {
		s.mu.RLock()
		isLive := s.streaming
		s.mu.RUnlock()
		if !isLive {
			s.ApplyTether(true)
		}
	}
}

func (s *StudioState) ToggleUplink() {
	s.mu.RLock()
	cur := s.streaming
	s.mu.RUnlock()
	if cur && s.sinks != nil {
		s.sinks.StopRecording()
	}
	s.ApplyTether(!cur)
}

func (s *StudioState) ToggleBlackout() {
	s.mu.Lock()
	s.blackout = !s.blackout
	blk := s.blackout
	cur := s.streaming
	s.mu.Unlock()
	s.ApplyTether(cur)
	if blk {
		s.Log("OLED BLACKOUT -> ENGAGED (0W COOL MODE)")
	} else {
		s.Log("OLED BLACKOUT -> AWAKE")
	}
}

func (s *StudioState) ToggleRawOffload() {
	s.mu.Lock()
	s.rawOffload = !s.rawOffload
	raw := s.rawOffload
	cur := s.streaming
	s.mu.Unlock()
	s.ApplyTether(cur)
	if raw {
		s.Log("RAW16 TARGET -> HOST NVME (0B PHONE STORAGE)")
	} else {
		s.Log("RAW16 TARGET -> PHONE DISK")
	}
}

func (s *StudioState) ToggleMonitor() {
	if s.sinks == nil {
		return
	}
	on := s.sinks.ToggleMonitor()
	s.mu.Lock()
	s.monitorOn = on
	s.mu.Unlock()
}

func (s *StudioState) CycleProfile() {
	s.mu.Lock()
	idx := 0
	for i, id := range profileOrder {
		if id == s.prof.ID {
			idx = i
			break
		}
	}
	nextID := profileOrder[(idx+1)%len(profileOrder)]
	s.prof = transportProfiles[nextID]
	cur := s.streaming
	s.mu.Unlock()
	s.ApplyTether(cur)
}

func (s *StudioState) patchSetting(patch map[string]any, label string) {
	resp, err := httpJSON(s.httpClient, http.MethodPost, s.controlURL("/api/settings"), patch)
	if err != nil {
		s.Log("SETTINGS ERR: " + err.Error())
		return
	}
	s.Log("CAM CTRL -> " + label)
	if st, ok := resp["settings"]; ok {
		s.mu.Lock()
		s.statusJSON["settings"] = st
		s.mu.Unlock()
	}
}

func (s *StudioState) CycleISO() {
	cur := int(getFloat(s.getNested("settings", "manualIso"), 0))
	idx := 0
	for i, v := range isoCycle {
		if v == cur {
			idx = i
			break
		}
	}
	nxt := isoCycle[(idx+1)%len(isoCycle)]
	var val any = nil
	lbl := "ISO AUTO"
	if nxt > 0 {
		val = nxt
		lbl = fmt.Sprintf("ISO %d", nxt)
	}
	s.patchSetting(map[string]any{"manualIso": val}, lbl)
}

func (s *StudioState) CycleShutter() {
	cur := int64(getFloat(s.getNested("settings", "manualExposureNs"), 0))
	idx := 0
	for i, opt := range shutterOpts {
		if opt.Ns == cur {
			idx = i
			break
		}
	}
	nxt := shutterOpts[(idx+1)%len(shutterOpts)]
	var val any = nil
	if nxt.Ns > 0 {
		val = nxt.Ns
	}
	s.patchSetting(map[string]any{"manualExposureNs": val}, "SHUTTER "+nxt.Label)
}

func (s *StudioState) CycleEngine() {
	cur := getString(s.getNested("settings", "engineMode"), engineCycle[0])
	idx := 0
	for i, v := range engineCycle {
		if v == cur {
			idx = i
			break
		}
	}
	nxt := engineCycle[(idx+1)%len(engineCycle)]
	s.patchSetting(map[string]any{"engineMode": nxt}, "ENGINE "+nxt)
}

func (s *StudioState) CyclePreset() {
	cur := getString(s.getNested("settings", "lightPreset"), presetCycle[0])
	idx := 0
	for i, v := range presetCycle {
		if v == cur {
			idx = i
			break
		}
	}
	nxt := presetCycle[(idx+1)%len(presetCycle)]
	s.patchSetting(map[string]any{"lightPreset": nxt}, "ASIC PRESET "+nxt)
}

func (s *StudioState) getNested(k1, k2 string) any {
	s.mu.RLock()
	defer s.mu.RUnlock()
	m, ok := s.statusJSON[k1].(map[string]any)
	if !ok {
		return nil
	}
	return m[k2]
}

func (s *StudioState) pollLoop(ctx context.Context) {
	ticker := time.NewTicker(1 * time.Second)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			st, err := httpJSON(s.httpClient, http.MethodGet, s.controlURL("/api/status"), nil)
			now := time.Now()
			s.mu.Lock()
			if err == nil && st != nil {
				s.statusJSON = st
			}
			dtSec := math.Max(0.2, now.Sub(s.lastSampleT).Seconds())
			dBytes := s.totalBytes - s.lastBytes
			dFrames := s.videoFrames - s.lastFrames
			s.currentMbps = (float64(dBytes) * 8.0) / (dtSec * 1_000_000.0)
			s.currentFPS = float64(dFrames) / dtSec
			s.mbpsHistory = append(s.mbpsHistory[1:], s.currentMbps)
			s.lastSampleT = now
			s.lastBytes = s.totalBytes
			s.lastFrames = s.videoFrames
			s.mu.Unlock()
		}
	}
}

func (s *StudioState) streamLoop(ctx context.Context) {
	for {
		select {
		case <-ctx.Done():
			return
		default:
		}
		s.mu.RLock()
		addr := fmt.Sprintf("%s:%d", s.host, s.streamPort)
		rcvbuf := s.prof.RcvBuf
		s.mu.RUnlock()

		conn, err := net.DialTimeout("tcp", addr, 4*time.Second)
		if err != nil {
			s.Log(fmt.Sprintf("LINK RETRY (%s) :: %v", addr, err))
			select {
			case <-ctx.Done():
				return
			case <-time.After(1500 * time.Millisecond):
				continue
			}
		}

		if tc, ok := conn.(*net.TCPConn); ok {
			_ = tc.SetNoDelay(true)
			_ = tc.SetReadBuffer(rcvbuf)
		}
		s.mu.Lock()
		s.connected = true
		s.mu.Unlock()
		s.Log("PV9S LINK LOCKED -> " + addr)

		for {
			select {
			case <-ctx.Done():
				_ = conn.Close()
				return
			default:
			}
			pkt, err := readPV9SPacketConn(conn, 15*time.Second)
			if err != nil {
				if errors.Is(err, errIdleTimeout) {
					continue
				}
				s.Log("PV9S LINK INTERRUPTED :: " + err.Error())
				break
			}
			s.mu.Lock()
			s.totalBytes += int64(pv9sHeaderSize + len(pkt.Payload))
			s.mu.Unlock()

			switch pkt.Type {
			case typeMetaJSON:
				var meta map[string]any
				if json.Unmarshal(pkt.Payload, &meta) == nil {
					if codec := getString(meta["codec"], ""); codec != "" {
						s.sinks.SetCodec(codec)
					}
					if sp, ok := meta["scanPose"].(map[string]any); ok {
						s.mu.Lock()
						s.lastScanPose = sp
						s.mu.Unlock()
					} else if msg := getString(meta["status"], ""); msg != "" {
						s.Log("HAL :: " + msg)
					} else if prof := getString(meta["profile"], ""); prof != "" {
						s.Log(fmt.Sprintf("STREAM :: %s %s %dx%d@%d",
							prof, strings.ToUpper(getString(meta["codec"], "")),
							int(getFloat(meta["width"], 0)), int(getFloat(meta["height"], 0)),
							int(getFloat(meta["fps"], 0))))
					}
				}
			case typeVideoConfig:
				if (pkt.Flags & flagHevc) != 0 {
					s.sinks.SetCodec("hevc")
				} else {
					s.sinks.SetCodec("h264")
				}
				s.sinks.WriteVideoConfig(pkt.Payload)
			case typeVideoFrame:
				s.sinks.WriteVideoFrame(pkt.Payload, (pkt.Flags&flagKeyframe) != 0)
				s.mu.Lock()
				s.videoFrames++
				s.mu.Unlock()
			case typeGyroBatch:
				s.sinks.WriteGyro(pkt.Payload)
			case typeRawDng:
				if name, err := s.sinks.SaveRawDNG(pkt.Payload, pkt.TimestampNs); err != nil {
					s.Log("RAW DNG SAVE ERR: " + err.Error())
				} else {
					s.sinks.SavePoseSidecar(name, s.currentPoseSnapshot())
					s.mu.Lock()
					s.rawSaved++
					s.mu.Unlock()
				}
			case typeLightLri:
				if name, err := s.sinks.SaveLightLRI(pkt.Payload, pkt.TimestampNs); err != nil {
					s.Log("5-CAM LRI SAVE ERR: " + err.Error())
				} else {
					s.sinks.SavePoseSidecar(name, s.currentPoseSnapshot())
					s.mu.Lock()
					s.lriSaved++
					s.mu.Unlock()
				}
			}
		}

		_ = conn.Close()
		s.mu.Lock()
		s.connected = false
		s.mu.Unlock()
		select {
		case <-ctx.Done():
			return
		case <-time.After(1500 * time.Millisecond):
		}
	}
}

func (s *StudioState) Shutdown() {
	if s.cancel != nil {
		s.cancel()
	}
	if s.sinks != nil {
		s.sinks.Close()
	}
	if s.remoteProxy != nil {
		ctx, cancel := context.WithTimeout(context.Background(), 1*time.Second)
		_ = s.remoteProxy.Shutdown(ctx)
		cancel()
	}
	_, _ = httpJSON(s.httpClient, http.MethodPost, s.controlURL("/api/tether"), map[string]any{
		"videoStreaming": false,
		"oledBlackout":   false,
	})
}

// ── BUBBLE TEA MODEL ─────────────────────────────────────────────────────────

type tickMsg time.Time

type tuiModel struct {
	state     *StudioState
	width     int
	height    int
	tick      int
	pulseUntil int
}

func (m tuiModel) Init() tea.Cmd {
	return tea.Tick(150*time.Millisecond, func(t time.Time) tea.Msg { return tickMsg(t) })
}

func (m tuiModel) Update(msg tea.Msg) (tea.Model, tea.Cmd) {
	switch msg := msg.(type) {
	case tea.WindowSizeMsg:
		m.width = msg.Width
		m.height = msg.Height
		return m, nil
	case tickMsg:
		m.tick++
		return m, tea.Tick(150*time.Millisecond, func(t time.Time) tea.Msg { return tickMsg(t) })
	case tea.KeyMsg:
		switch msg.String() {
		case "q", "Q", "ctrl+c", "esc":
			return m, tea.Quit
		case " ":
			m.pulseUntil = m.tick + 10
			go m.state.FireShutter()
		case "r", "R":
			go m.state.ToggleClipRecord()
		case "u", "U":
			go m.state.ToggleUplink()
		case "w", "W":
			go m.state.OpenWebUI()
		case "l", "L":
			go m.state.LaunchFiveCam()
		case "b", "B":
			go m.state.ToggleBlackout()
		case "o", "O":
			go m.state.ToggleRawOffload()
		case "m", "M":
			m.state.ToggleMonitor()
		case "p", "P":
			go m.state.CycleProfile()
		case "i", "I":
			go m.state.CycleISO()
		case "s", "S":
			go m.state.CycleShutter()
		case "e", "E":
			go m.state.CycleEngine()
		case "a", "A":
			go m.state.CyclePreset()
		case "v", "V":
			go m.state.ToggleEIS()
		case "t", "T":
			go m.state.ToggleTorch()
		case "n", "N":
			go m.state.ToggleMono()
		case "x", "X":
			go m.state.CycleRecordingPreset()
		case "z", "Z":
			go m.state.ZeroScanSensors()
		}
	}
	return m, nil
}

func (s *StudioState) ToggleEIS() {
	cur := getBool(s.getNested("settings", "videoStabilization"), false)
	next := !cur
	lbl := "EIS OFF (CLEAN GYROFLOW .GCSV)"
	if next {
		lbl = "EIS ON (IN-CAM STABILIZED)"
	}
	s.patchSetting(map[string]any{"videoStabilization": next}, lbl)
}

func (s *StudioState) ToggleTorch() {
	cur := getBool(s.getNested("settings", "torchEnabled"), false)
	next := !cur
	lbl := "TORCH LED OFF"
	if next {
		lbl = "TORCH LED ON (CLOSE ILLUM)"
	}
	s.patchSetting(map[string]any{"torchEnabled": next}, lbl)
}

func (s *StudioState) ToggleMono() {
	cur := getBool(s.getNested("settings", "monochromeMode"), false)
	next := !cur
	lbl := "COLOR ISP MODE"
	if next {
		lbl = "NIGHT B&W MONO ISP MODE"
	}
	s.patchSetting(map[string]any{"monochromeMode": next}, lbl)
}

func (s *StudioState) ApplyRecordingPreset(presetID string) {
	rp, ok := recPresets[presetID]
	if !ok {
		return
	}
	resp, err := httpJSON(s.httpClient, http.MethodPost, s.controlURL("/api/preset"), map[string]any{"preset": presetID})
	if err != nil {
		s.Log("PRESET ERR: " + err.Error())
		return
	}
	s.mu.Lock()
	if tp, exists := transportProfiles[rp.Transport]; exists {
		if rp.Width > 0 {
			tp.Width = rp.Width
		}
		if rp.Height > 0 {
			tp.Height = rp.Height
		}
		if rp.FPS > 0 {
			tp.FPS = rp.FPS
		}
		if rp.Bitrate > 0 {
			tp.Bitrate = rp.Bitrate
		}
		s.prof = tp
	}
	s.blackout = rp.Blackout
	s.rawOffload = rp.RawOffload
	if st, ok := resp["settings"]; ok {
		s.statusJSON["settings"] = st
	}
	if th, ok := resp["tether"]; ok {
		s.statusJSON["tether"] = th
	}
	s.mu.Unlock()
	s.Log(fmt.Sprintf("RECORDING PRESET -> %s (%s)", presetID, rp.Label))
}

func (s *StudioState) CycleRecordingPreset() {
	cur := getString(s.getNested("settings", "activePreset"), "")
	idx := -1
	for i, id := range recPresetOrder {
		if id == cur {
			idx = i
			break
		}
	}
	nextID := recPresetOrder[(idx+1)%len(recPresetOrder)]
	s.ApplyRecordingPreset(nextID)
}

func (s *StudioState) currentPoseSnapshot() map[string]any {
	s.mu.RLock()
	defer s.mu.RUnlock()
	if len(s.lastScanPose) > 0 {
		return s.lastScanPose
	}
	if sen, ok := s.statusJSON["sensors"].(map[string]any); ok {
		return sen
	}
	return nil
}

func (s *StudioState) ZeroScanSensors() {
	resp, err := httpJSON(s.httpClient, http.MethodPost, s.controlURL("/api/sensors/config"), map[string]any{
		"zeroAltitude":         true,
		"zeroMagneticBaseline": true,
	})
	if err != nil {
		s.Log("SENSOR ZERO ERR: " + err.Error())
		return
	}
	s.mu.Lock()
	s.statusJSON["sensors"] = resp
	s.mu.Unlock()
	s.Log("3D SCAN SENSORS ZEROED :: ΔALT=0.0m // MAG BASELINE LOCKED")
}

func (s *StudioState) LaunchFiveCam() {
	if _, err := httpJSON(s.httpClient, http.MethodPost, s.controlURL("/api/launch-5cam"), map[string]any{}); err != nil {
		s.Log("5-CAM LAUNCH ERR: " + err.Error())
		return
	}
	s.Log("5-CAM ENGINE LAUNCHED :: LRI INTERCEPTOR ARMED")
}

func (s *StudioState) OpenWebUI() {
	s.mu.RLock()
	h, cp := s.host, s.controlPort
	rp := s.cfg.remotePort
	s.mu.RUnlock()
	target := fmt.Sprintf("http://%s:%d", h, cp)
	if rp > 0 {
		target = fmt.Sprintf("http://127.0.0.1:%d", rp)
	}
	if err := openBrowserURL(target); err != nil {
		s.Log("WEB OPEN ERR: " + err.Error())
	} else {
		s.Log("WEB STUDIO -> " + target)
	}
}

func formatDurationClock(d time.Duration) string {
	total := int(d.Seconds())
	if total < 0 {
		total = 0
	}
	hrs := total / 3600
	mins := (total % 3600) / 60
	secs := total % 60
	return fmt.Sprintf("%02d:%02d:%02d", hrs, mins, secs)
}

func truncText(s string, maxLen int) string {
	if maxLen <= 0 {
		return ""
	}
	r := []rune(s)
	if len(r) <= maxLen {
		return s
	}
	if maxLen <= 1 {
		return string(r[:maxLen])
	}
	return string(r[:maxLen-1]) + "…"
}

func (m tuiModel) View() string {
	w := m.width
	h := m.height
	if w <= 0 {
		w = 104
	}
	if h <= 0 {
		h = 32
	}
	if w < 36 || h < 10 {
		return styleYel.Render(fmt.Sprintf("AOP-09 // RESIZE TILE (%dx%d)", w, h))
	}

	s := m.state
	s.mu.RLock()
	connected := s.connected
	curMbps := s.currentMbps
	curFPS := s.currentFPS
	vFrames := s.videoFrames
	rawSaved := s.rawSaved
	totBytes := s.totalBytes
	prof := s.prof
	useUSB := s.useUSB
	host := s.host
	sPort := s.streamPort
	blkLocal := s.blackout
	rawLocal := s.rawOffload
	monOn := s.monitorOn
	hist := append([]float64(nil), s.mbpsHistory...)
	logs := append([]string(nil), s.logs...)
	st := s.statusJSON
	s.mu.RUnlock()

	var isRec, isArmed bool
	var recElapsed time.Duration
	var lastMkv string
	var clipCount int
	if s.sinks != nil {
		isRec, isArmed, recElapsed, lastMkv, clipCount = s.sinks.RecordingStatus()
	}

	tether, _ := st["tether"].(map[string]any)
	health, _ := st["health"].(map[string]any)
	cam, _ := st["settings"].(map[string]any)

	live := getBool(tether["videoStreaming"], false)
	firing := m.tick <= m.pulseUntil
	pulseGlyph := []string{"◉", "◎", "●", "◎"}[(m.tick/2)%4]
	scanGlyph := []string{"◢", "◣", "◤", "◥"}[(m.tick/2)%4]
	recDot := "●"
	if (m.tick/4)%2 == 1 {
		recDot = "○"
	}

	narrow := w < 96
	compactH := h < 24

	// ── RESPONSIVE SCI-FI HEADER ─────────────────────────────────────────────
	titleStr := "AOP-09 // BEHOLDER ARRAY :: TELEMETRY DECK"
	if w < 86 {
		titleStr = "AOP-09 // BEHOLDER"
	}
	if w < 54 {
		titleStr = "AOP-09"
	}
	title := styleTitleBadge.Render(titleStr)

	var statePill string
	switch {
	case isRec:
		statePill = " " + styleRecBadge.Render(fmt.Sprintf("%s %s", recDot, formatDurationClock(recElapsed)))
	case isArmed:
		statePill = " " + styleArmedBadge.Render(fmt.Sprintf("%s IDR", scanGlyph))
	}

	var linkBadge string
	if w >= 66 {
		if connected {
			linkBadge = styleGreen.Render(fmt.Sprintf(" %s SYNC ", pulseGlyph))
		} else {
			linkBadge = styleYel.Render(fmt.Sprintf(" %s SCAN ", scanGlyph))
		}
	}
	clock := styleClockBadge.Render(time.Now().Format("15:04:05"))
	usedHeader := lipgloss.Width(title) + lipgloss.Width(statePill) + lipgloss.Width(linkBadge) + lipgloss.Width(clock)
	gapW := maxInt(1, w-usedHeader)
	header := title + statePill + strings.Repeat(" ", gapW) + linkBadge + clock

	xport := fmt.Sprintf("RF-5G %s:%d", host, sPort)
	if useUSB {
		xport = fmt.Sprintf("USB-3.1 :%d", sPort)
	}
	bridgeTxt := "BRIDGE OFF"
	if s.cfg.remotePort > 0 {
		bridgeTxt = fmt.Sprintf("BUS :%d", s.cfg.remotePort)
	}
	subHeader := lipgloss.NewStyle().MaxWidth(w).Render(
		styleCyan.Render("LINK "+xport) + styleLabel.Render(" // ") +
			styleYel.Render(strings.ToUpper(prof.ID)) + styleLabel.Render(" // ") +
			styleMag.Render(bridgeTxt),
	)

	// ── PANEL DIMENSIONS (WIDE 2-COL vs NARROW STACKED FOR XMONAD) ───────────
	var innerLeft, innerRight int
	if narrow {
		innerLeft = maxInt(30, w-4)
		innerRight = innerLeft
	} else {
		leftW := (w - 1) / 2
		rightW := w - leftW - 1
		innerLeft = maxInt(30, leftW-4)
		innerRight = maxInt(30, rightW-4)
	}

	engLbl := truncText(getString(cam["engineLabel"], getString(cam["engineMode"], "5-NODE FUSION")), maxInt(10, innerLeft-28))
	preLbl := truncText(getString(cam["lightPresetLabel"], getString(cam["lightPreset"], "LUX-5")), maxInt(10, innerLeft-28))
	isoVal := int(getFloat(cam["manualIso"], 0))
	isoStr := "AUTO"
	if isoVal > 0 {
		isoStr = fmt.Sprintf("%d", isoVal)
	}
	expStr := formatShutter(int64(getFloat(cam["manualExposureNs"], 0)))

	bat := int(getFloat(health["batteryPercent"], -1))
	pwr := getString(health["powerSource"], "--")
	batRatio := 0.0
	batStr := "--%"
	if bat >= 0 {
		batRatio = float64(bat) / 100.0
		batStr = fmt.Sprintf("%d%% %s", bat, pwr)
	}
	batStyle := styleGreen
	if bat >= 0 && bat <= 15 {
		batStyle = styleRed
	} else if bat >= 0 && bat < 40 {
		batStyle = styleYel
	}

	tempC := getFloat(health["tempC"], -1)
	tempRatio := 0.0
	tempStr := "--.-°C"
	tempStyle := styleCyan
	if tempC >= 0 {
		tempRatio = (tempC - 20.0) / 35.0
		if tempC >= 45.0 {
			tempStyle = styleRed
			tempStr = fmt.Sprintf("%.1f°C CRIT", tempC)
		} else if tempC >= 41.0 {
			tempStyle = styleYel
			tempStr = fmt.Sprintf("%.1f°C WARN", tempC)
		} else {
			tempStr = fmt.Sprintf("%.1f°C NOM", tempC)
		}
	}

	blkOn := getBool(tether["oledBlackout"], blkLocal)
	rawOnly := getBool(tether["rawOffloadOnly"], rawLocal)
	oledLine := styleYel.Render("ACTIVE")
	if blkOn {
		oledLine = styleGreen.Render("DARK 0W")
	}
	rawLine := styleVal.Render(fmt.Sprintf("LOCAL(%d)", int(getFloat(st["mediaCount"], 0))))
	if rawOnly {
		rawLine = styleCyan.Render(fmt.Sprintf("NVME(%d)", rawSaved))
	}

	// Animated 5-Node Optical Array Diagram (adapts to narrow XMonad columns)
	nStyle := styleCyan
	coreStyle := styleMag
	if firing {
		nStyle = styleYel
		coreStyle = styleGreen
	} else if isRec {
		nStyle = styleRed
		coreStyle = styleYel
	} else if live {
		nStyle = styleGreen
		coreStyle = styleCyan
	}
	nodeGlyph := "◆"
	if firing {
		nodeGlyph = "★"
	} else if isRec {
		nodeGlyph = "◈"
	}

	barW := minInt(14, maxInt(6, innerLeft-24))
	var leftLines []string
	leftLines = append(leftLines, styleMag.Render("▸ SENSOR ARRAY // LUX CAPACITOR"))
	if innerLeft >= 44 && !compactH {
		leftLines = append(leftLines,
			"  "+nStyle.Render("["+nodeGlyph+" M1]")+styleLabel.Render("───")+nStyle.Render("["+nodeGlyph+" M2]")+"  "+styleLabel.Render("CORE ")+styleCyan.Render(engLbl),
			"    "+styleLabel.Render("╲ ")+coreStyle.Render("("+pulseGlyph+" LUX)")+styleLabel.Render(" ╱")+"    "+styleLabel.Render("MATX ")+styleMag.Render(preLbl),
			"  "+nStyle.Render("["+nodeGlyph+" R1]")+styleLabel.Render("─")+nStyle.Render("["+nodeGlyph+" M3]")+styleLabel.Render("─")+nStyle.Render("["+nodeGlyph+" R2]")+"  "+styleLabel.Render("GAIN ")+styleVal.Render(fmt.Sprintf("%s // %s", isoStr, expStr)),
			"",
		)
	} else {
		leftLines = append(leftLines,
			nStyle.Render(fmt.Sprintf("[%s M1 M2 M3 R1 R2]", nodeGlyph))+" "+coreStyle.Render("("+pulseGlyph+" LUX)"),
			styleLabel.Render("GAIN ")+styleVal.Render(fmt.Sprintf("%s // %s", isoStr, expStr))+"  "+styleMag.Render(preLbl),
		)
	}
	sensorsMap, _ := st["sensors"].(map[string]any)
	hdg := getFloat(sensorsMap["headingDeg"], 0)
	pitch := getFloat(sensorsMap["pitchDeg"], 0)
	roll := getFloat(sensorsMap["rollDeg"], 0)
	dAlt := getFloat(sensorsMap["deltaAltitudeM"], 0)
	luxVal := getFloat(sensorsMap["lux"], 0)
	magDelta := getFloat(sensorsMap["magDeltaUt"], 0)
	magSlot := getString(sensorsMap["magAccessorySlot"], "NONE")
	stillLock := getBool(sensorsMap["isStationary"], false)

	stillTag := styleLabel.Render("MOV")
	if stillLock {
		stillTag = styleGreen.Render("LOCK")
	}
	magStyle := styleCyan
	if magSlot != "NONE" {
		magStyle = styleYel
	}

	eisOn := getBool(cam["videoStabilization"], false)
	monoOn := getBool(cam["monochromeMode"], false)
	torchOn := getBool(cam["torchEnabled"], false)
	eisTag := styleCyan.Render("GYRO")
	if eisOn {
		eisTag = styleGreen.Render("EIS")
	}
	if monoOn {
		eisTag += " " + styleMag.Render("B&W")
	}
	if torchOn {
		eisTag += " " + styleYel.Render("LED")
	}

	leftLines = append(leftLines,
		styleLabel.Render("CELL ")+batStyle.Render("["+makeBar(batRatio, barW)+"] "+batStr),
		styleLabel.Render("TEMP ")+tempStyle.Render("["+makeBar(tempRatio, barW)+"] "+tempStr),
		styleLabel.Render("OLED ")+oledLine+styleLabel.Render("  SINK ")+rawLine+styleLabel.Render("  STAB ")+eisTag,
	)
	if !compactH && len(sensorsMap) > 0 {
		leftLines = append(leftLines,
			styleLabel.Render("POSE ")+styleVal.Render(fmt.Sprintf("%03.0f° P%+.0f° R%+.0f° ", hdg, pitch, roll))+stillTag,
			styleLabel.Render("3D   ")+styleCyan.Render(fmt.Sprintf("Δ%+.1fm ", dAlt))+styleVal.Render(fmt.Sprintf("%.0flx ", luxVal))+magStyle.Render(fmt.Sprintf("M+%.0fµT", magDelta)),
		)
	}

	leftBorderColor := colCyan
	if isRec {
		leftBorderColor = colAmber
	}
	leftPane := lipgloss.NewStyle().
		Border(lipgloss.DoubleBorder()).
		BorderForeground(leftBorderColor).
		Padding(0, 1).
		Width(innerLeft).
		Render(strings.Join(leftLines, "\n"))

	// ── RIGHT / UPLINK PANE ──────────────────────────────────────────────────
	var streamBadge string
	switch {
	case isRec:
		streamBadge = styleRed.Render(fmt.Sprintf("%s ARCHIVING %s %dx%d@%d [%s]", recDot, strings.ToUpper(prof.Codec), prof.Width, prof.Height, prof.FPS, formatDurationClock(recElapsed)))
	case isArmed:
		streamBadge = styleYel.Render(fmt.Sprintf("%s ARCHIVE ARMED :: SYNCING IDR", scanGlyph))
	case live:
		streamBadge = styleCyan.Render(fmt.Sprintf("%s LIVE %s %dx%d@%d (STANDBY)", pulseGlyph, strings.ToUpper(prof.Codec), prof.Width, prof.Height, prof.FPS))
	default:
		streamBadge = styleLabel.Render("○ IDLE — [U] UPLINK / [R] REC")
	}

	drops := int64(getFloat(tether["droppedVideoFrames"], 0))
	relQ := int(getFloat(tether["reliableQueueDepth"], 0))
	tgtMbps := int(getFloat(tether["currentBitrateMbps"], float64(prof.Bitrate)))
	dropStyle := styleGreen
	dropTxt := "0 LOSS"
	if drops > 0 {
		dropStyle = styleRed
		dropTxt = fmt.Sprintf("%d DROP", drops)
	}

	waveW := maxInt(16, innerRight-2)
	wTop, wMid, wBot := makeWaveform3Row(hist, math.Max(float64(prof.Bitrate)*1.1, 15.0), waveW)

	waveTopStyle, waveMidStyle, waveBotStyle := styleCyan, styleMag, styleVio
	rightBorderColor := colMagenta
	if isRec {
		waveTopStyle, waveMidStyle, waveBotStyle = styleYel, styleRed, styleMag
		rightBorderColor = colRed
	}

	led := func(on bool, lbl string, activeStyle lipgloss.Style) string {
		if on {
			return activeStyle.Render("●" + lbl)
		}
		return styleLabel.Render("○" + lbl)
	}
	var mkvInfo string
	switch {
	case isRec:
		mkvInfo = styleLabel.Render("CLIP ") + styleRed.Render(truncText(fmt.Sprintf("● %s (%s)", lastMkv, formatDurationClock(recElapsed)), innerRight-6))
	case lastMkv != "":
		mkvInfo = styleLabel.Render("CLIP ") + styleGreen.Render(truncText(fmt.Sprintf("✓ %s (#%d)", lastMkv, clipCount), innerRight-6))
	default:
		mkvInfo = styleLabel.Render("CLIP ") + styleLabel.Render("STANDBY — [R] TO RECORD")
	}

	rightLines := []string{
		styleCyan.Render("▸ OPTICAL UPLINK // NVDEC-2000"),
		streamBadge,
		styleLabel.Render("FLOW ") + styleGreen.Render(fmt.Sprintf("%.1fM", curMbps)) +
			styleLabel.Render(fmt.Sprintf("/%dM ", tgtMbps)) + styleVal.Render(fmt.Sprintf("%.0fHz ", curFPS)) +
			dropStyle.Render(dropTxt),
		styleLabel.Render("DATA ") + styleCyan.Render(fmt.Sprintf("%d pkts // %s // Q:%d", vFrames, formatBytes(totBytes), relQ)),
	}
	if compactH {
		rightLines = append(rightLines, waveMidStyle.Render(makeSparkline(hist, math.Max(float64(prof.Bitrate)*1.1, 15.0), waveW)))
	} else {
		rightLines = append(rightLines,
			waveTopStyle.Render(wTop),
			waveMidStyle.Render(wMid),
			waveBotStyle.Render(wBot),
		)
	}
	rightLines = append(rightLines,
		led(monOn, "NVDEC", styleGreen)+" "+led(isRec, "REC", styleRed)+" "+
			led(s.cfg.rawOutDir != "", "NVME", styleCyan)+" "+led(s.cfg.v4l2 != "", "V4L2", styleGreen)+" "+
			led(s.cfg.remotePort > 0, "BRG", styleMag),
		mkvInfo,
	)

	rightPane := lipgloss.NewStyle().
		Border(lipgloss.DoubleBorder()).
		BorderForeground(rightBorderColor).
		Padding(0, 1).
		Width(innerRight).
		Render(strings.Join(rightLines, "\n"))

	var mainBody string
	if narrow {
		mainBody = lipgloss.JoinVertical(lipgloss.Left, rightPane, leftPane)
	} else {
		mainBody = lipgloss.JoinHorizontal(lipgloss.Top, leftPane, " ", rightPane)
	}

	// ── FOOTER KEYCAP BAR (RESPONSIVE 1 OR 2 LINES) ──────────────────────────
	recKeyLabel := "REC"
	recKeyStyle := styleKeycapYellow
	if isRec || isArmed {
		recKeyLabel = "STOP"
		recKeyStyle = styleRecBadge
	}
	k1 := lipgloss.NewStyle().MaxWidth(w).Render(strings.Join([]string{
		recKeyStyle.Render("R") + " " + recKeyLabel,
		styleKeycapYellow.Render("SPC") + " PULSE",
		styleKeycapYellow.Render("U") + " LINK",
		styleKeycapYellow.Render("B") + " DARK",
		styleKeycapYellow.Render("M") + " MON",
		styleKeycapYellow.Render("W") + " WEB",
		styleKeycapYellow.Render("P") + " BUS",
	}, " "))
	k2 := lipgloss.NewStyle().MaxWidth(w).Render(strings.Join([]string{
		styleKeycapCyan.Render("L") + " 5CAM",
		styleKeycapCyan.Render("Z") + " ZERO",
		styleKeycapCyan.Render("V") + " EIS",
		styleKeycapCyan.Render("T") + " LED",
		styleKeycapCyan.Render("N") + " B&W",
		styleKeycapCyan.Render("X") + " MODE",
		styleKeycapCyan.Render("O") + " NVME",
		styleKeycapCyan.Render("I") + " GAIN",
		styleKeycapCyan.Render("S") + " GATE",
		styleKeycapCyan.Render("E") + " CORE",
		styleKeycapCyan.Render("A") + " MATX",
		styleKeycapCyan.Render("Q") + " HALT",
	}, " "))

	footerLines := 2
	if h < 18 {
		footerLines = 1
	}

	// ── SYSTEM BUS LOG STREAM (ONLY SHOWN WHEN HEIGHT ALLOWS) ────────────────
	usedH := 2 + lipgloss.Height(mainBody) + footerLines
	remH := h - usedH
	sections := []string{header, subHeader, mainBody}

	if remH >= 4 {
		logLinesCap := maxInt(1, remH-3)
		startIdx := maxInt(0, len(logs)-logLinesCap)
		var renderedLogs []string
		renderedLogs = append(renderedLogs, styleYel.Render("▸ SYSTEM BUS // EVENT STREAM"))
		for _, line := range logs[startIdx:] {
			line = truncText(line, maxInt(10, w-6))
			switch {
			case strings.Contains(line, "ARCHIVE STARTED"):
				renderedLogs = append(renderedLogs, styleRed.Render(line))
			case strings.Contains(line, "ARCHIVE FINALIZED") || strings.Contains(line, "RAW16") || strings.Contains(line, "SHUTTER"):
				renderedLogs = append(renderedLogs, styleGreen.Render(line))
			case strings.Contains(line, "ERR") || strings.Contains(line, "FAIL"):
				renderedLogs = append(renderedLogs, styleRed.Render(line))
			case strings.Contains(line, "HAL ::") || strings.Contains(line, "ASIC"):
				renderedLogs = append(renderedLogs, styleMag.Render(line))
			case strings.Contains(line, "LOCKED") || strings.Contains(line, "ONLINE") || strings.Contains(line, "LIVE") || strings.Contains(line, "WEB STUDIO"):
				renderedLogs = append(renderedLogs, styleCyan.Render(line))
			default:
				renderedLogs = append(renderedLogs, styleVal.Render(line))
			}
		}
		for len(renderedLogs) < logLinesCap+1 {
			renderedLogs = append(renderedLogs, "")
		}
		logBorderColor := colViolet
		if isRec {
			logBorderColor = colRed
		}
		logPane := lipgloss.NewStyle().
			Border(lipgloss.RoundedBorder()).
			BorderForeground(logBorderColor).
			Padding(0, 1).
			Width(maxInt(32, w-4)).
			Render(strings.Join(renderedLogs, "\n"))
		sections = append(sections, logPane)
	}

	sections = append(sections, k1)
	if footerLines == 2 {
		sections = append(sections, k2)
	}

	return lipgloss.NewStyle().MaxWidth(w).MaxHeight(h).Render(
		lipgloss.JoinVertical(lipgloss.Left, sections...),
	)
}

func makeWaveform3Row(vals []float64, maxVal float64, width int) (string, string, string) {
	if maxVal < 1 {
		maxVal = 1
	}
	slice := vals
	if len(slice) > width {
		slice = slice[len(slice)-width:]
	}
	pad := width - len(slice)
	var top, mid, bot strings.Builder
	for i := 0; i < pad; i++ {
		top.WriteRune(' ')
		mid.WriteRune(' ')
		bot.WriteRune('▁')
	}
	for _, v := range slice {
		r := v / maxVal
		if r < 0 {
			r = 0
		}
		if r > 1 {
			r = 1
		}
		// 24 vertical sub-levels across 3 rows (8 levels per row)
		lvl := int(math.Round(r * 24.0))
		b := minInt(8, lvl)
		m := minInt(8, maxInt(0, lvl-8))
		t := minInt(8, maxInt(0, lvl-16))
		if b == 0 {
			bot.WriteRune('▁')
		} else {
			bot.WriteRune(sparkRunes[b])
		}
		mid.WriteRune(sparkRunes[m])
		top.WriteRune(sparkRunes[t])
	}
	return top.String(), mid.String(), bot.String()
}

func minInt(a, b int) int {
	if a < b {
		return a
	}
	return b
}

func makeBar(ratio float64, width int) string {
	if ratio < 0 {
		ratio = 0
	}
	if ratio > 1 {
		ratio = 1
	}
	filled := int(math.Round(ratio * float64(width)))
	return strings.Repeat("█", filled) + strings.Repeat("░", width-filled)
}

func makeSparkline(vals []float64, maxVal float64, width int) string {
	if maxVal < 1 {
		maxVal = 1
	}
	slice := vals
	if len(slice) > width {
		slice = slice[len(slice)-width:]
	}
	var sb strings.Builder
	for i := len(slice); i < width; i++ {
		sb.WriteRune(' ')
	}
	for _, v := range slice {
		r := v / maxVal
		if r < 0 {
			r = 0
		}
		if r > 1 {
			r = 1
		}
		idx := int(math.Round(r * float64(len(sparkRunes)-1)))
		sb.WriteRune(sparkRunes[idx])
	}
	return sb.String()
}

func formatShutter(ns int64) string {
	if ns <= 0 {
		return "AUTO"
	}
	if ns >= 900_000_000 {
		return fmt.Sprintf("%.1fs", float64(ns)/1e9)
	}
	return fmt.Sprintf("1/%d", maxInt(1, int(math.Round(1e9/float64(ns)))))
}

func formatBytes(n int64) string {
	switch {
	case n < 1024:
		return fmt.Sprintf("%d B", n)
	case n < 1024*1024:
		return fmt.Sprintf("%.1f KB", float64(n)/1024.0)
	case n < 1024*1024*1024:
		return fmt.Sprintf("%.1f MB", float64(n)/(1024.0*1024.0))
	default:
		return fmt.Sprintf("%.2f GB", float64(n)/(1024.0*1024.0*1024.0))
	}
}

func getString(v any, def string) string {
	if s, ok := v.(string); ok && s != "" {
		return s
	}
	return def
}

func getFloat(v any, def float64) float64 {
	if f, ok := v.(float64); ok {
		return f
	}
	return def
}

func getBool(v any, def bool) bool {
	if b, ok := v.(bool); ok {
		return b
	}
	return def
}

func maxInt(a, b int) int {
	if a > b {
		return a
	}
	return b
}

func main() {
	var cfg cliConfig
	flag.StringVar(&cfg.preset, "preset", "", "Unified recording profile: cinema-4k-gyro, webcam-1080p60-eis, handheld-wifi-eis, scanner-5cam-3d, monochrome-raw-studio, lowlight-longrange, security-night-close")
	flag.BoolVar(&cfg.eis, "eis", false, "Enable on-phone Camera2 electronic video stabilization (keep off for Gyroflow)")
	flag.StringVar(&cfg.profile, "profile", "usb-studio", "Transport profile: usb-studio, usb-1080p60, wifi-5g, wifi-safe")
	flag.BoolVar(&cfg.usb, "usb", false, "Force USB-C adb forward")
	flag.StringVar(&cfg.host, "host", "", "Phone IP for wifi-* profiles")
	flag.IntVar(&cfg.port, "port", 9095, "PV9S stream port")
	flag.IntVar(&cfg.controlPort, "control-port", 8080, "Phone HTTP control port")
	flag.StringVar(&cfg.codec, "codec", "", "Override codec: hevc or h264")
	flag.IntVar(&cfg.width, "width", 0, "Override width")
	flag.IntVar(&cfg.height, "height", 0, "Override height")
	flag.IntVar(&cfg.fps, "fps", 0, "Override FPS")
	flag.IntVar(&cfg.bitrate, "bitrate", 0, "Override bitrate in Mbps")
	flag.BoolVar(&cfg.noAutoStart, "no-auto-start", false, "Do not auto-start video stream")
	flag.BoolVar(&cfg.autoRecord, "auto-record", false, "Start MKV+Gyroflow clip recording immediately on boot")
	flag.BoolVar(&cfg.blackout, "blackout", false, "Start with phone OLED blackout enabled")
	flag.BoolVar(&cfg.rawOffload, "raw-offload", false, "Stream RAW16 DNG straight to NVMe (0B phone storage)")
	flag.StringVar(&cfg.hwdec, "hwdec", "nvdec", "mpv/ffmpeg hardware decode backend (default: nvdec)")
	flag.BoolVar(&cfg.noMonitor, "no-monitor", false, "Start without launching mpv monitor")
	flag.StringVar(&cfg.v4l2, "v4l2", "", "Optional v4l2loopback device (e.g. /dev/video10)")
	flag.StringVar(&cfg.recordDir, "record", "", "Directory for zero-reencode .mkv + Gyroflow .gcsv")
	flag.StringVar(&cfg.rawOutDir, "raw-out", "./StudioCaptures/raw", "Directory for incoming RAW16 .dng")
	flag.IntVar(&cfg.remotePort, "remote-port", 8088, "LAN bridge port for Apple Watch / iPhone (0=off)")
	flag.Parse()

	if cfg.preset != "" {
		rp, ok := recPresets[cfg.preset]
		if !ok {
			fmt.Fprintf(os.Stderr, "Unknown --preset %q (choose: %s)\n", cfg.preset, strings.Join(recPresetOrder, ", "))
			os.Exit(2)
		}
		cfg.profile = rp.Transport
		if !cfg.blackout {
			cfg.blackout = rp.Blackout
		}
		if !cfg.rawOffload {
			cfg.rawOffload = rp.RawOffload
		}
		if !cfg.eis {
			cfg.eis = rp.EIS
		}
		if cfg.width == 0 && rp.Width > 0 {
			cfg.width = rp.Width
		}
		if cfg.height == 0 && rp.Height > 0 {
			cfg.height = rp.Height
		}
		if cfg.fps == 0 && rp.FPS > 0 {
			cfg.fps = rp.FPS
		}
		if cfg.bitrate == 0 && rp.Bitrate > 0 {
			cfg.bitrate = rp.Bitrate
		}
	}

	prof, ok := transportProfiles[cfg.profile]
	if !ok {
		fmt.Fprintf(os.Stderr, "Unknown profile %q (choose: usb-studio, usb-1080p60, wifi-5g, wifi-safe)\n", cfg.profile)
		os.Exit(2)
	}
	if !prof.USB && !cfg.usb && cfg.host == "" {
		fmt.Fprintf(os.Stderr, "Profile %q requires --host <phone-ip>\n", cfg.profile)
		os.Exit(2)
	}

	state := NewStudioState(cfg)
	state.Start(context.Background())
	defer state.Shutdown()

	p := tea.NewProgram(tuiModel{state: state}, tea.WithAltScreen())
	if _, err := p.Run(); err != nil {
		fmt.Fprintf(os.Stderr, "TUI error: %v\n", err)
		os.Exit(1)
	}
}
