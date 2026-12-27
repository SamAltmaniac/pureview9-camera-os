package au.pureview.appliance

import android.view.KeyEvent
import au.pureview.appliance.camera.CaptureFormat
import au.pureview.appliance.camera.CaptureSettings
import au.pureview.appliance.camera.EngineMode
import au.pureview.appliance.camera.LightVendorPreset
import au.pureview.appliance.input.BluetoothShutterController
import au.pureview.appliance.network.WifiTetherServer
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.net.HttpURLConnection
import java.net.ServerSocket
import java.net.URL
import java.nio.file.Files

class PureViewApplianceUnitTest {

    @Test
    fun bluetoothHidClickerCrossKeyDebouncePreventsDoubleShot() {
        var fakeTimeMs = 1_000L
        val bt = BluetoothShutterController(debounceWindowMs = 320L, clockMs = { fakeTimeMs })

        // Many Bluetooth HID tripod clickers emit VOLUME_UP followed 40ms later by ENTER
        assertEquals(
            BluetoothShutterController.Action.TRIGGER_SHUTTER,
            bt.onKeyDown(KeyEvent.KEYCODE_VOLUME_UP, null)
        )
        fakeTimeMs += 40L
        assertEquals(
            BluetoothShutterController.Action.CONSUMED_DEBOUNCED,
            bt.onKeyDown(KeyEvent.KEYCODE_ENTER, null)
        )

        // Next intentional press after debounce window triggers cleanly
        fakeTimeMs += 350L
        assertEquals(
            BluetoothShutterController.Action.TRIGGER_SHUTTER,
            bt.onKeyDown(KeyEvent.KEYCODE_CAMERA, null)
        )
    }

    @Test
    fun captureSettingsFormatAndRemotePatchRoundTrip() {
        assertEquals("AUTO", CaptureSettings.formatShutter(null))
        assertEquals("1/1000", CaptureSettings.formatShutter(1_000_000L))
        assertEquals("1.0s", CaptureSettings.formatShutter(1_000_000_000L))

        val initial = CaptureSettings()
        val patch = JSONObject()
            .put("engineMode", "FAST_CAMERA2_PRO")
            .put("format", "RAW_DNG_ONLY")
            .put("lightPreset", "MONO_3CAM")
            .put("videoStabilization", true)
            .put("manualIso", 400)
            .put("manualExposureNs", 4_000_000L)

        val updated = WifiTetherServer.applyJsonToSettings(initial, patch)
        assertEquals(EngineMode.FAST_CAMERA2_PRO, updated.engineMode)
        assertEquals(CaptureFormat.RAW_DNG_ONLY, updated.format)
        assertEquals(LightVendorPreset.MONO_3CAM, updated.lightPreset)
        assertTrue(updated.videoStabilization)
        assertEquals(400, updated.manualIso)
        assertEquals(4_000_000L, updated.manualExposureNs)

        // Resetting back to AUTO via null/0 and disabling EIS
        val reset = WifiTetherServer.applyJsonToSettings(
            updated,
            JSONObject()
                .put("manualIso", 0)
                .put("manualExposureNs", JSONObject.NULL)
                .put("videoStabilization", false)
        )
        assertNull(reset.manualIso)
        assertNull(reset.manualExposureNs)
        assertEquals(false, reset.videoStabilization)
    }

    @Test
    fun wifiTetherServerServesStudioApiAndStreamsRawDng() {
        val tempDir = Files.createTempDirectory("pv9_test").toFile()
        val sampleDng = File(tempDir, "PV9_20261225_001.dng").apply {
            writeBytes(ByteArray(4096) { (it % 251).toByte() })
        }

        val freePort = ServerSocket(0).use { it.localPort }
        var shutterTriggered = false
        var activeSettings = CaptureSettings()

        val server = WifiTetherServer(
            port = freePort,
            bridge = object : WifiTetherServer.ServerBridge {
                override fun getPreviewJpeg(): ByteArray = byteArrayOf(0xFF.toByte(), 0xD8.toByte(), 0xFF.toByte(), 0xD9.toByte())
                override fun triggerRemoteShutter(): Boolean {
                    shutterTriggered = true
                    return true
                }
                override fun getCurrentSettings(): CaptureSettings = activeSettings
                override fun applyRemoteSettings(updated: CaptureSettings) {
                    activeSettings = updated
                }
                override fun listMediaFiles(): List<File> = listOf(sampleDng)
                override fun getProbeJson(): JSONObject = JSONObject().put("codename", "AOP_sprout")
                override fun getUploadStats(): Pair<Int, Int> = 0 to 3
            }
        )

        try {
            assertTrue(server.start())

            // 1. Check status JSON
            val statusJson = JSONObject(URL("http://127.0.0.1:$freePort/api/status").readText())
            assertEquals(3, statusJson.getInt("uploadSynced"))
            assertEquals(1, statusJson.getInt("mediaCount"))

            // 2. Trigger remote shutter
            val capConn = (URL("http://127.0.0.1:$freePort/api/capture").openConnection() as HttpURLConnection).apply {
                requestMethod = "POST"
            }
            assertEquals(200, capConn.responseCode)
            assertTrue(shutterTriggered)

            // 3. Download full RAW DNG binary stream
            val downloaded = URL("http://127.0.0.1:$freePort/media/${sampleDng.name}").readBytes()
            assertEquals(4096, downloaded.size)
            assertEquals(sampleDng.readBytes().toList(), downloaded.toList())

            // 4. Apple Watch Shortcuts plain-text endpoints & Mobile Remote HTML
            val watchStatus = URL("http://127.0.0.1:$freePort/watch/status").readText()
            assertTrue(watchStatus.contains("1 shots"))
            val watchHtml = URL("http://127.0.0.1:$freePort/watch").readText()
            assertTrue(watchHtml.contains("PV9 Watch"))
            val mobileHtml = URL("http://127.0.0.1:$freePort/remote").readText()
            assertTrue(mobileHtml.contains("PureView 9 Remote"))

            // 5. Recording Presets API (list + apply webcam-1080p60-eis + security-night-close + lowlight-close-stealth)
            val presetsJson = JSONObject(URL("http://127.0.0.1:$freePort/api/presets").readText())
            assertEquals(8, presetsJson.getJSONArray("presets").length())
            val presetConn = (URL("http://127.0.0.1:$freePort/api/preset").openConnection() as HttpURLConnection).apply {
                requestMethod = "POST"
                doOutput = true
                setRequestProperty("Content-Type", "application/json")
                outputStream.use { it.write("""{"preset":"webcam-1080p60-eis"}""".toByteArray()) }
            }
            assertEquals(200, presetConn.responseCode)
            assertTrue(activeSettings.videoStabilization)
            assertEquals("webcam-1080p60-eis", activeSettings.activePreset)

            val nightConn = (URL("http://127.0.0.1:$freePort/api/preset").openConnection() as HttpURLConnection).apply {
                requestMethod = "POST"
                doOutput = true
                setRequestProperty("Content-Type", "application/json")
                outputStream.use { it.write("""{"preset":"security-night-close"}""".toByteArray()) }
            }
            assertEquals(200, nightConn.responseCode)
            assertEquals("security-night-close", activeSettings.activePreset)
            assertTrue(activeSettings.monochromeMode)
            assertEquals(false, activeSettings.videoStabilization)
            assertEquals(3200, activeSettings.manualIso)
            assertEquals(41_666_667L, activeSettings.manualExposureNs)
            assertEquals(1.25f, activeSettings.manualFocusDiopters)

            val stealthConn = (URL("http://127.0.0.1:$freePort/api/preset").openConnection() as HttpURLConnection).apply {
                requestMethod = "POST"
                doOutput = true
                setRequestProperty("Content-Type", "application/json")
                outputStream.use { it.write("""{"preset":"lowlight-close-stealth"}""".toByteArray()) }
            }
            assertEquals(200, stealthConn.responseCode)
            assertEquals("lowlight-close-stealth", activeSettings.activePreset)
            assertEquals(false, activeSettings.torchEnabled)
            assertEquals(false, activeSettings.monochromeMode)
            assertEquals(false, activeSettings.videoStabilization)
            assertEquals(null, activeSettings.manualIso)
            assertEquals(null, activeSettings.manualExposureNs)
            assertEquals(1.43f, activeSettings.manualFocusDiopters)
        } finally {
            server.stop()
            tempDir.deleteRecursively()
        }
    }

    @Test
    fun pv9sProtocolAndTetherServerRoundTrip() {
        val freePort = ServerSocket(0).use { it.localPort }
        val server = au.pureview.appliance.stream.TetherStreamServer(port = freePort)
        try {
            assertTrue(server.start())
            server.publishMetadata(JSONObject().put("codec", "hevc").put("width", 1920))
            server.publishVideoConfig(byteArrayOf(0x00, 0x00, 0x00, 0x01, 0x40), isHevc = true)

            java.net.Socket("127.0.0.1", freePort).use { client ->
                client.soTimeout = 3_000
                val inp = client.getInputStream()

                val p1 = au.pureview.appliance.stream.Pv9sProtocol.readPacket(inp)!!
                assertEquals(au.pureview.appliance.stream.Pv9sProtocol.TYPE_META_JSON, p1.type)
                assertTrue(String(p1.payload).contains("hevc"))

                val p2 = au.pureview.appliance.stream.Pv9sProtocol.readPacket(inp)!!
                assertEquals(au.pureview.appliance.stream.Pv9sProtocol.TYPE_VIDEO_CONFIG, p2.type)
                assertEquals(5, p2.payload.size)

                val fakeDng = ByteArray(1024) { (it % 199).toByte() }
                assertTrue(server.publishRawDng(fakeDng, timestampNs = 123456789L))
                val p3 = au.pureview.appliance.stream.Pv9sProtocol.readPacket(inp)!!
                assertEquals(au.pureview.appliance.stream.Pv9sProtocol.TYPE_RAW_DNG, p3.type)
                assertEquals(123456789L, p3.timestampNs)
                assertEquals(fakeDng.toList(), p3.payload.toList())

                val tmpLri = File.createTempFile("pv9_test_", ".lri").apply {
                    writeBytes("LELR".toByteArray() + ByteArray(2048) { (it % 173).toByte() })
                }
                assertTrue(server.publishLightLriFile(tmpLri, timestampNs = 987654321L, deleteAfterSend = true))
                val p4 = au.pureview.appliance.stream.Pv9sProtocol.readPacket(inp)!!
                assertEquals(au.pureview.appliance.stream.Pv9sProtocol.TYPE_LIGHT_LRI, p4.type)
                assertEquals(987654321L, p4.timestampNs)
                assertEquals(2052, p4.payload.size)
                assertEquals("LELR", String(p4.payload, 0, 4))
            }
            assertEquals(
                au.pureview.appliance.stream.TetherVideoEncoder.TransportProfile.WIFI_5G,
                au.pureview.appliance.stream.TetherVideoEncoder.TransportProfile.fromId("wifi-5g")
            )
            assertEquals(
                au.pureview.appliance.stream.TetherVideoEncoder.TransportProfile.USB_STUDIO,
                au.pureview.appliance.stream.TetherVideoEncoder.TransportProfile.fromId("usb-studio")
            )
        } finally {
            server.stop()
        }
    }

    @Test
    fun sensorMathAndMagneticSlotTests() {
        // Sea-level ISA pressure -> ~0m altitude; lower pressure -> positive altitude
        assertEquals(0f, au.pureview.appliance.sensor.SensorMath.pressureToAltitudeM(1013.25f), 0.1f)
        val alt1000 = au.pureview.appliance.sensor.SensorMath.pressureToAltitudeM(1000.0f)
        assertTrue(alt1000 in 105f..120f)

        // Lux -> EV100 (2.5 lux = EV0, 2560 lux = EV10)
        assertEquals(0f, au.pureview.appliance.sensor.SensorMath.luxToEv100(2.5f), 0.01f)
        assertEquals(10f, au.pureview.appliance.sensor.SensorMath.luxToEv100(2560f), 0.01f)

        // 3D Hall-effect magnetometer slot classification
        assertEquals("NONE", au.pureview.appliance.sensor.SensorMath.classifyMagneticSlot(20f, 30f, 40f, deltaUt = 10f))
        assertEquals("POS_Z", au.pureview.appliance.sensor.SensorMath.classifyMagneticSlot(15f, -20f, 310f, deltaUt = 260f))
        assertEquals("NEG_X", au.pureview.appliance.sensor.SensorMath.classifyMagneticSlot(-290f, 40f, 10f, deltaUt = 240f))
    }
}
