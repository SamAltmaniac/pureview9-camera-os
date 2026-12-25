package au.pureview.appliance.ui

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.util.AttributeSet
import android.view.View

/**
 * Lightweight 64-bin real-time Luminance Histogram overlay optimized for P-OLED contrast.
 * Highlights shadow crush (bin 0) and highlight clipping (bin 63) in amber/red.
 */
class HistogramView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : View(context, attrs) {

    private var bins: IntArray = IntArray(64)
    private var clipWarning: Boolean = false

    private val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.argb(170, 12, 15, 20)
        style = Paint.Style.FILL
    }
    private val borderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.argb(90, 255, 255, 255)
        style = Paint.Style.STROKE
        strokeWidth = 2f
    }
    private val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.argb(165, 225, 235, 245)
        style = Paint.Style.FILL
    }
    private val clipPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.rgb(255, 92, 92)
        style = Paint.Style.FILL
    }
    private val path = Path()

    fun updateBins(newBins: IntArray) {
        if (newBins.isEmpty()) return
        bins = newBins.copyOf()
        val total = bins.sum().coerceAtLeast(1)
        clipWarning = (bins.last().toFloat() / total) > 0.03f
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 4f || h <= 4f) return

        canvas.drawRoundRect(1f, 1f, w - 1f, h - 1f, 10f, 10f, bgPaint)

        val maxVal = (bins.maxOrNull() ?: 1).coerceAtLeast(1)
        val pad = 6f
        val plotW = w - pad * 2
        val plotH = h - pad * 2
        val stepX = plotW / (bins.size - 1).coerceAtLeast(1)

        path.reset()
        path.moveTo(pad, h - pad)
        for (i in bins.indices) {
            val norm = (bins[i].toFloat() / maxVal).coerceIn(0f, 1f)
            val x = pad + i * stepX
            val y = (h - pad) - (norm * plotH)
            path.lineTo(x, y)
        }
        path.lineTo(w - pad, h - pad)
        path.close()

        canvas.drawPath(path, fillPaint)
        if (clipWarning) {
            canvas.drawCircle(w - 12f, 12f, 5f, clipPaint)
        }
        canvas.drawRoundRect(1f, 1f, w - 1f, h - 1f, 10f, 10f, borderPaint)
    }
}
