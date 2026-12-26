package main

import (
	"bufio"
	"bytes"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

const (
	pv9sMagic      = "PV9S"
	pv9sVersion    = 1
	pv9sHeaderSize = 24

	typeVideoConfig = 1
	typeVideoFrame  = 2
	typeRawDng      = 3
	typeGyroBatch   = 4
	typeMetaJSON    = 5
	typeLightLri    = 6

	flagKeyframe = 1 << 0
	flagHevc     = 1 << 1
)

type TransportProfile struct {
	ID       string
	USB      bool
	Codec    string
	Width    int
	Height   int
	FPS      int
	Bitrate  int // Mbps
	Adaptive bool
	RcvBuf   int
}

var transportProfiles = map[string]TransportProfile{
	"usb-studio": {
		ID: "usb-studio", USB: true, Codec: "hevc",
		Width: 3840, Height: 2160, FPS: 30, Bitrate: 100, Adaptive: false, RcvBuf: 4 * 1024 * 1024,
	},
	"usb-1080p60": {
		ID: "usb-1080p60", USB: true, Codec: "hevc",
		Width: 1920, Height: 1080, FPS: 60, Bitrate: 80, Adaptive: false, RcvBuf: 4 * 1024 * 1024,
	},
	"wifi-5g": {
		ID: "wifi-5g", USB: false, Codec: "hevc",
		Width: 1920, Height: 1080, FPS: 30, Bitrate: 28, Adaptive: true, RcvBuf: 2 * 1024 * 1024,
	},
	"wifi-safe": {
		ID: "wifi-safe", USB: false, Codec: "hevc",
		Width: 1280, Height: 720, FPS: 30, Bitrate: 10, Adaptive: true, RcvBuf: 1024 * 1024,
	},
}

var profileOrder = []string{"usb-studio", "usb-1080p60", "wifi-5g", "wifi-safe"}

type PV9SPacket struct {
	Type        uint8
	StreamID    uint8
	Flags       uint8
	TimestampNs uint64
	Sequence    uint32
	Payload     []byte
}

var errIdleTimeout = errors.New("pv9s idle timeout")

func readPV9SPacket(r io.Reader) (*PV9SPacket, error) {
	return readPV9SPacketWithDeadline(r, nil, 0)
}

func readPV9SPacketConn(conn net.Conn, idleTimeout time.Duration) (*PV9SPacket, error) {
	return readPV9SPacketWithDeadline(conn, conn, idleTimeout)
}

func readPV9SPacketWithDeadline(r io.Reader, conn net.Conn, idleTimeout time.Duration) (*PV9SPacket, error) {
	var hdr [pv9sHeaderSize]byte
	// Read first byte with idleTimeout: safe to retry only if 0 bytes were consumed.
	if conn != nil && idleTimeout > 0 {
		_ = conn.SetReadDeadline(time.Now().Add(idleTimeout))
	}
	n0, err := r.Read(hdr[:1])
	if err != nil {
		if n0 == 0 {
			if ne, ok := err.(net.Error); ok && ne.Timeout() {
				return nil, errIdleTimeout
			}
		}
		return nil, err
	}
	// Once byte 0 of a frame has arrived, never swallow timeouts — finish header cleanly.
	if conn != nil {
		_ = conn.SetReadDeadline(time.Now().Add(30 * time.Second))
	}
	if _, err := io.ReadFull(r, hdr[1:]); err != nil {
		return nil, err
	}
	if string(hdr[0:4]) != pv9sMagic {
		return nil, fmt.Errorf("invalid PV9S magic: %q", hdr[0:4])
	}
	if hdr[4] != pv9sVersion {
		return nil, fmt.Errorf("unsupported PV9S version: %d", hdr[4])
	}
	payloadLen := binary.BigEndian.Uint32(hdr[16:20])
	if payloadLen > 256*1024*1024 {
		return nil, fmt.Errorf("payload too large: %d", payloadLen)
	}
	payload := make([]byte, payloadLen)
	// Read payload in chunks while refreshing the read deadline on progress so 80-150 MB
	// 5-camera .lri containers never hit a fixed timeout mid-transfer.
	for off := uint32(0); off < payloadLen; {
		if conn != nil {
			_ = conn.SetReadDeadline(time.Now().Add(30 * time.Second))
		}
		end := off + 256*1024
		if end > payloadLen {
			end = payloadLen
		}
		n, rerr := r.Read(payload[off:end])
		off += uint32(n)
		if rerr != nil {
			return nil, rerr
		}
	}
	return &PV9SPacket{
		Type:        hdr[5],
		StreamID:    hdr[6],
		Flags:       hdr[7],
		TimestampNs: binary.BigEndian.Uint64(hdr[8:16]),
		Sequence:    binary.BigEndian.Uint32(hdr[20:24]),
		Payload:     payload,
	}, nil
}

func pickFreeLocalPort() (int, error) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return 0, err
	}
	defer ln.Close()
	return ln.Addr().(*net.TCPAddr).Port, nil
}

func adbForwardWithFallback(preferredLocal, remotePort int, logFn func(string)) (int, error) {
	cmd := exec.Command("adb", "forward", fmt.Sprintf("tcp:%d", preferredLocal), fmt.Sprintf("tcp:%d", remotePort))
	out, err := cmd.CombinedOutput()
	if err == nil {
		return preferredLocal, nil
	}
	if strings.Contains(string(out), "Address already in use") {
		alt, perr := pickFreeLocalPort()
		if perr != nil {
			return 0, perr
		}
		cmd2 := exec.Command("adb", "forward", fmt.Sprintf("tcp:%d", alt), fmt.Sprintf("tcp:%d", remotePort))
		out2, err2 := cmd2.CombinedOutput()
		if err2 == nil {
			logFn(fmt.Sprintf("PORT %d BUSY :: FORWARDED localhost:%d -> phone:%d", preferredLocal, alt, remotePort))
			return alt, nil
		}
		return 0, fmt.Errorf("adb forward failed: %s", strings.TrimSpace(string(out2)))
	}
	return 0, fmt.Errorf("adb forward failed: %s", strings.TrimSpace(string(out)))
}

func startRemoteProxy(listenPort int, targetHost string, targetPort int, logFn func(string), onToggleClip func() (bool, string)) (*http.Server, error) {
	targetURL, err := url.Parse(fmt.Sprintf("http://%s:%d", targetHost, targetPort))
	if err != nil {
		return nil, err
	}
	proxy := httputil.NewSingleHostReverseProxy(targetURL)
	proxy.ErrorHandler = func(w http.ResponseWriter, _ *http.Request, e error) {
		http.Error(w, fmt.Sprintf("Proxy error: %v", e), http.StatusBadGateway)
	}
	mux := http.NewServeMux()
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/watch/toggle-rec" && onToggleClip != nil {
			started, info := onToggleClip()
			state := "REC STOPPED"
			if started {
				state = "REC STARTED"
			}
			w.Header().Set("Content-Type", "text/plain; charset=utf-8")
			_, _ = fmt.Fprintf(w, "%s | %s", state, info)
			return
		}
		proxy.ServeHTTP(w, r)
	})
	srv := &http.Server{
		Addr:    fmt.Sprintf("0.0.0.0:%d", listenPort),
		Handler: mux,
	}
	ln, err := net.Listen("tcp", srv.Addr)
	if err != nil {
		return nil, err
	}
	go func() {
		_ = srv.Serve(ln)
	}()
	logFn(fmt.Sprintf("WATCH/PHONE BRIDGE ONLINE :: http://0.0.0.0:%d/remote", listenPort))
	return srv, nil
}

type childSink struct {
	cmd   *exec.Cmd
	stdin io.WriteCloser
}

func (c *childSink) write(p []byte) {
	if c == nil || c.stdin == nil {
		return
	}
	_, _ = c.stdin.Write(p)
}

func (c *childSink) close() {
	if c == nil {
		return
	}
	if c.stdin != nil {
		_ = c.stdin.Close()
	}
	if c.cmd != nil && c.cmd.Process != nil {
		done := make(chan struct{})
		go func() {
			_ = c.cmd.Wait()
			close(done)
		}()
		select {
		case <-done:
		case <-time.After(2 * time.Second):
			_ = c.cmd.Process.Kill()
		}
	}
}

type SinkManager struct {
	mu            sync.Mutex
	codec         string
	hwdec         string
	enableMonitor bool
	v4l2Device    string
	recordDir     string
	rawOutDir     string
	logFn         func(string)

	monitor    *childSink
	v4l2       *childSink
	recorder   *childSink
	gyroFile   *os.File
	gyroWriter *bufio.Writer
	started    bool

	csdCache  []byte
	recArmed  bool
	recording bool
	recStart  time.Time
	lastMkv   string
	clipCount int
}

func NewSinkManager(codec, hwdec string, enableMonitor bool, v4l2Dev, recordDir, rawOutDir string, logFn func(string)) *SinkManager {
	if recordDir != "" {
		_ = os.MkdirAll(recordDir, 0o755)
	}
	if rawOutDir != "" {
		_ = os.MkdirAll(rawOutDir, 0o755)
	}
	return &SinkManager{
		codec:         codec,
		hwdec:         hwdec,
		enableMonitor: enableMonitor,
		v4l2Device:    v4l2Dev,
		recordDir:     recordDir,
		rawOutDir:     rawOutDir,
		logFn:         logFn,
	}
}

func (s *SinkManager) spawn(name string, args ...string) (*childSink, error) {
	cmd := exec.Command(name, args...)
	cmd.Stdout = io.Discard
	cmd.Stderr = io.Discard
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	if err := cmd.Start(); err != nil {
		_ = stdin.Close()
		return nil, err
	}
	return &childSink{cmd: cmd, stdin: stdin}, nil
}

func (s *SinkManager) lavfFormatLocked() string {
	if s.codec == "hevc" {
		return "hevc"
	}
	return "h264"
}

func (s *SinkManager) startLiveSinksLocked() {
	if s.started {
		return
	}
	s.started = true
	lavfFmt := s.lavfFormatLocked()

	if s.enableMonitor && s.monitor == nil {
		sink, err := s.spawn(
			"mpv",
			"--no-terminal",
			"--hwdec="+s.hwdec,
			"--profile=low-latency",
			"--untimed",
			"--no-cache",
			"--cache-pause=no",
			"--demuxer-lavf-format="+lavfFmt,
			"--title=PureView 9 Studio Monitor (RTX NVDEC)",
			"-",
		)
		if err != nil {
			s.logFn(fmt.Sprintf("ERR MPV LAUNCH: %v", err))
		} else {
			s.monitor = sink
			if len(s.csdCache) > 0 {
				s.monitor.write(s.csdCache)
			}
			s.logFn(fmt.Sprintf("RTX NVDEC MONITOR ONLINE :: mpv (%s / %s)", s.hwdec, strings.ToUpper(lavfFmt)))
		}
	}

	if s.v4l2Device != "" && s.v4l2 == nil {
		args := []string{"-hide_banner", "-loglevel", "error"}
		if s.hwdec == "nvdec" || s.hwdec == "cuda" {
			args = append(args, "-hwaccel", "cuda")
		}
		args = append(args,
			"-fflags", "nobuffer",
			"-flags", "low_delay",
			"-f", lavfFmt,
			"-i", "pipe:0",
			"-vf", "format=yuv420p",
			"-f", "v4l2",
			s.v4l2Device,
		)
		sink, err := s.spawn("ffmpeg", args...)
		if err != nil {
			s.logFn(fmt.Sprintf("ERR V4L2 LAUNCH: %v", err))
		} else {
			s.v4l2 = sink
			if len(s.csdCache) > 0 {
				s.v4l2.write(s.csdCache)
			}
			s.logFn("V4L2 WEBCAM ONLINE -> " + s.v4l2Device)
		}
	}
}

func (s *SinkManager) beginRecorderLocked() {
	dir := s.recordDir
	if dir == "" {
		dir = "./StudioCaptures"
	}
	_ = os.MkdirAll(dir, 0o755)
	lavfFmt := s.lavfFormatLocked()
	stamp := time.Now().Format("20060102_150405")
	mkvPath := filepath.Join(dir, "PV9_"+stamp+".mkv")
	gcsvPath := filepath.Join(dir, "PV9_"+stamp+".gcsv")
	sink, err := s.spawn(
		"ffmpeg",
		"-hide_banner",
		"-loglevel", "error",
		"-use_wallclock_as_timestamps", "1",
		"-fflags", "+genpts",
		"-f", lavfFmt,
		"-i", "pipe:0",
		"-c:v", "copy",
		mkvPath,
	)
	if err != nil {
		s.logFn(fmt.Sprintf("ERR RECORDER: %v", err))
		s.recArmed = false
		return
	}
	s.recorder = sink
	if len(s.csdCache) > 0 {
		s.recorder.write(s.csdCache)
	}
	s.lastMkv = filepath.Base(mkvPath)
	s.recording = true
	s.recArmed = false
	s.recStart = time.Now()
	s.clipCount++
	s.logFn("ARCHIVE STARTED -> " + mkvPath)

	f, ferr := os.Create(gcsvPath)
	if ferr == nil {
		s.gyroFile = f
		s.gyroWriter = bufio.NewWriter(f)
		_, _ = s.gyroWriter.WriteString(
			"GYROFLOW IMU LOG\nversion,1.3\nid,Nokia_9_PureView_AOP_sprout\n" +
				"orientation,XYZ\ntscale,0.000000001\ngscale,1.0\nascale,1.0\nt,gx,gy,gz,ax,ay,az\n",
		)
		_ = s.gyroWriter.Flush()
	}
}

func (s *SinkManager) StartRecording() {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.recording || s.recArmed {
		return
	}
	s.recArmed = true
	s.logFn("ARCHIVE ARMED :: SYNCING NEXT KEYFRAME...")
}

func (s *SinkManager) StopRecording() {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.recArmed = false
	if !s.recording && s.recorder == nil {
		return
	}
	dur := time.Since(s.recStart).Round(time.Second)
	name := s.lastMkv
	s.recorder.close()
	s.recorder = nil
	if s.gyroWriter != nil {
		_ = s.gyroWriter.Flush()
		s.gyroWriter = nil
	}
	if s.gyroFile != nil {
		_ = s.gyroFile.Close()
		s.gyroFile = nil
	}
	s.recording = false
	s.logFn(fmt.Sprintf("ARCHIVE FINALIZED -> %s (%s)", name, dur))
}

func (s *SinkManager) ToggleRecording() bool {
	s.mu.Lock()
	active := s.recording || s.recArmed
	s.mu.Unlock()
	if active {
		s.StopRecording()
		return false
	}
	s.StartRecording()
	return true
}

func (s *SinkManager) RecordingStatus() (recording bool, armed bool, elapsed time.Duration, fileName string, clips int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.recording {
		elapsed = time.Since(s.recStart)
	}
	return s.recording, s.recArmed, elapsed, s.lastMkv, s.clipCount
}

func (s *SinkManager) SetCodec(codec string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if codec == "hevc" || codec == "h264" {
		s.codec = codec
	}
}

func (s *SinkManager) ToggleMonitor() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.enableMonitor = !s.enableMonitor
	if !s.enableMonitor && s.monitor != nil {
		s.monitor.close()
		s.monitor = nil
		s.logFn("RTX NVDEC MONITOR -> CLOSED")
	} else if s.enableMonitor && s.started {
		s.started = false
		s.logFn("RTX NVDEC MONITOR -> ARMED")
	}
	return s.enableMonitor
}

func (s *SinkManager) LastMkvName() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.lastMkv
}

func (s *SinkManager) WriteVideoConfig(csd []byte) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.csdCache = append([]byte(nil), csd...)
	s.startLiveSinksLocked()
	s.monitor.write(csd)
	s.v4l2.write(csd)
	if s.recording && s.recorder != nil {
		s.recorder.write(csd)
	}
}

func (s *SinkManager) WriteVideoFrame(data []byte, isKeyFrame bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.startLiveSinksLocked()
	s.monitor.write(data)
	s.v4l2.write(data)
	if s.recArmed && isKeyFrame {
		s.beginRecorderLocked()
	}
	if s.recording && s.recorder != nil {
		s.recorder.write(data)
	}
}

func (s *SinkManager) WriteGyro(csvBytes []byte) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.recording && s.gyroWriter != nil {
		_, _ = s.gyroWriter.Write(csvBytes)
		_ = s.gyroWriter.Flush()
	}
}

func (s *SinkManager) SaveRawDNG(dngBytes []byte, timestampNs uint64) (string, error) {
	dir := s.rawOutDir
	if dir == "" {
		dir = "./StudioCaptures/raw"
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return "", err
	}
	stamp := time.Now().Format("20060102_150405.000")
	stamp = strings.ReplaceAll(stamp, ".", "_")
	name := fmt.Sprintf("PV9_%s_%d.dng", stamp, timestampNs)
	finalPath := filepath.Join(dir, name)
	tmpPath := filepath.Join(dir, "."+name+".tmp")
	if err := os.WriteFile(tmpPath, dngBytes, 0o644); err != nil {
		return "", err
	}
	if err := os.Rename(tmpPath, finalPath); err != nil {
		return "", err
	}
	mb := float64(len(dngBytes)) / (1024.0 * 1024.0)
	s.logFn(fmt.Sprintf("RAW16 DNG SAVED (%.2f MB) -> %s", mb, name))
	return name, nil
}

func (s *SinkManager) SaveLightLRI(lriBytes []byte, timestampNs uint64) (string, error) {
	dir := s.rawOutDir
	if dir == "" {
		dir = "./StudioCaptures/raw"
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return "", err
	}
	stamp := time.Now().Format("20060102_150405.000")
	stamp = strings.ReplaceAll(stamp, ".", "_")
	name := fmt.Sprintf("PV9_5CAM_%s_%d.lri", stamp, timestampNs)
	finalPath := filepath.Join(dir, name)
	tmpPath := filepath.Join(dir, "."+name+".tmp")
	if err := os.WriteFile(tmpPath, lriBytes, 0o644); err != nil {
		return "", err
	}
	if err := os.Rename(tmpPath, finalPath); err != nil {
		return "", err
	}
	mb := float64(len(lriBytes)) / (1024.0 * 1024.0)
	s.logFn(fmt.Sprintf("5-CAM LIGHT .LRI CAPTURED (%.2f MB) -> %s", mb, name))
	return name, nil
}

func (s *SinkManager) SavePoseSidecar(mediaName string, pose map[string]any) {
	if mediaName == "" || len(pose) == 0 {
		return
	}
	dir := s.rawOutDir
	if dir == "" {
		dir = "./StudioCaptures/raw"
	}
	_ = os.MkdirAll(dir, 0o755)
	b, err := json.MarshalIndent(pose, "", "  ")
	if err != nil {
		return
	}
	_ = os.WriteFile(filepath.Join(dir, mediaName+".pose.json"), b, 0o644)
}

func (s *SinkManager) Close() {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.monitor.close()
	s.monitor = nil
	s.v4l2.close()
	s.v4l2 = nil
	s.recorder.close()
	s.recorder = nil
	if s.gyroWriter != nil {
		_ = s.gyroWriter.Flush()
		s.gyroWriter = nil
	}
	if s.gyroFile != nil {
		_ = s.gyroFile.Close()
		s.gyroFile = nil
	}
	s.started = false
}

func httpJSON(client *http.Client, method, endpoint string, payload any) (map[string]any, error) {
	var body io.Reader
	if payload != nil {
		b, err := json.Marshal(payload)
		if err != nil {
			return nil, err
		}
		body = bytes.NewReader(b)
	}
	req, err := http.NewRequest(method, endpoint, body)
	if err != nil {
		return nil, err
	}
	if payload != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	resp, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 400 {
		return nil, errors.New(resp.Status)
	}
	var out map[string]any
	if err := json.NewDecoder(resp.Body).Decode(&out); err != nil {
		return nil, err
	}
	return out, nil
}

func openBrowserURL(targetURL string) error {
	cmd := exec.Command("xdg-open", targetURL)
	cmd.Stdout = io.Discard
	cmd.Stderr = io.Discard
	return cmd.Start()
}
