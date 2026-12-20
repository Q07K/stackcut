package com.q07k.stackview

import android.app.Activity
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapRegionDecoder
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.GestureDetector
import android.view.Gravity
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.View
import android.widget.FrameLayout
import android.widget.LinearLayout

/** 썸네일 지정: move and zoom the picked image under a 3:4 frame, then save the framed part. */
class CoverActivity : Activity() {
    private lateinit var crop: CropView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val image = intent.getStringExtra(IMAGE)?.let(Uri::parse) ?: return finish()
        val folder = intent.getStringExtra(FOLDER) ?: return finish()

        val root = FrameLayout(this).apply { setBackgroundColor(Color.BLACK) }
        crop = CropView(this)
        root.addView(crop)

        val top = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        top.addView(label("취소", 16f, Color.WHITE).apply {
            setPadding(dp(20), dp(14), dp(20), dp(14))
            setOnClickListener { finish() }
        })
        top.addView(label("썸네일 지정", 17f, Color.WHITE, bold = true).apply { gravity = Gravity.CENTER }, lp(0, WRAP, 1f))
        top.addView(View(this), lp(dp(72), 1))
        root.addView(top, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.TOP))

        val bottom = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
        }
        bottom.addView(label("끌어서 옮기고, 두 손가락으로 확대해요", 13f, 0xB3FFFFFF.toInt()).apply { gravity = Gravity.CENTER; setPadding(0, 0, 0, dp(14)) })
        bottom.addView(pill("저장", primary = false) { save(folder) }.apply { setTextColor(C.TEXT) }, lp(MATCH, dp(50)))
        root.addView(bottom, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.BOTTOM))

        setContentView(root)
        edgeToEdge(root) { b ->
            top.setPadding(b.left, b.top, b.right, 0)
            bottom.setPadding(dp(20) + b.left, 0, dp(20) + b.right, dp(16) + b.bottom)
            crop.insetTop = b.top + dp(52)
            crop.insetBottom = b.bottom + dp(100)
        }

        Thread {
            val bmp = runCatching { load(this, image) }.getOrNull()
            runOnUiThread { if (bmp == null) finish() else crop.bitmap = bmp }
        }.start()
    }

    private fun save(folder: String) {
        val out = crop.framed(OUT_W, OUT_H) ?: return
        Covers.saveCustom(this, folder, out)
        finish()
    }

    companion object {
        const val IMAGE = "image"
        const val FOLDER = "folder"
        private const val OUT_W = 600
        private const val OUT_H = 800

        /**
         * The picked image, scaled to at most 1440 px wide. Very tall images
         * (a whole episode) keep only their top part, three widths tall.
         */
        @Suppress("DEPRECATION")
        fun load(context: Context, uri: Uri): Bitmap? =
            context.contentResolver.openFileDescriptor(uri, "r")?.use { pfd ->
                val decoder = (if (Build.VERSION.SDK_INT >= 31) BitmapRegionDecoder.newInstance(pfd)
                else BitmapRegionDecoder.newInstance(pfd.fileDescriptor, false)) ?: return null
                try {
                    val w = decoder.width
                    val h = minOf(decoder.height, w * 3)
                    var sample = 1
                    while (w / sample > 1440) sample *= 2
                    decoder.decodeRegion(Rect(0, 0, w, h), BitmapFactory.Options().apply { inSampleSize = sample })
                } finally {
                    decoder.recycle()
                }
            }
    }
}

/** Shows a bitmap under a fixed 3:4 frame; drag to move, pinch to zoom. The frame always stays filled. */
class CropView(context: Context) : View(context) {
    var bitmap: Bitmap? = null
        set(v) { field = v; reset() }
    var insetTop = 0
        set(v) { field = v; reset() }
    var insetBottom = 0
        set(v) { field = v; reset() }

    private var scale = 1f
    private var tx = 0f
    private var ty = 0f
    private val frame = RectF()
    private val dim = Paint().apply { color = 0x99000000.toInt() }
    private val border = Paint().apply {
        style = Paint.Style.STROKE
        color = Color.WHITE
        strokeWidth = resources.displayMetrics.density * 2
    }
    private val bmpPaint = Paint(Paint.FILTER_BITMAP_FLAG)

    private val drag = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent) = true
        override fun onScroll(e1: MotionEvent?, e2: MotionEvent, dx: Float, dy: Float): Boolean {
            tx -= dx
            ty -= dy
            clamp()
            invalidate()
            return true
        }
    })
    private val pinch = ScaleGestureDetector(context, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
        override fun onScale(d: ScaleGestureDetector): Boolean {
            val s = (scale * d.scaleFactor).coerceIn(minScale(), minScale() * 6)
            val f = s / scale
            tx = d.focusX - (d.focusX - tx) * f
            ty = d.focusY - (d.focusY - ty) * f
            scale = s
            clamp()
            invalidate()
            return true
        }
    })

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) = reset()

    private fun reset() {
        val b = bitmap ?: return
        if (width == 0) return
        val availH = height - insetTop - insetBottom
        val fw = minOf(width * 0.8f, availH * 0.9f * 3 / 4)
        val fh = fw * 4 / 3
        val left = (width - fw) / 2
        val top = insetTop + (availH - fh) / 2
        frame.set(left, top, left + fw, top + fh)
        scale = minScale()
        // Start on the top of the image, centred across.
        tx = frame.centerX() - b.width * scale / 2
        ty = frame.top
        clamp()
        invalidate()
    }

    private fun minScale(): Float {
        val b = bitmap ?: return 1f
        return maxOf(frame.width() / b.width, frame.height() / b.height)
    }

    private fun clamp() {
        val b = bitmap ?: return
        val w = b.width * scale
        val h = b.height * scale
        tx = tx.coerceIn(frame.right - w, frame.left)
        ty = ty.coerceIn(frame.bottom - h, frame.top)
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        pinch.onTouchEvent(event)
        if (!pinch.isInProgress) drag.onTouchEvent(event)
        return true
    }

    override fun onDraw(canvas: Canvas) {
        val b = bitmap ?: return
        val m = Matrix().apply { postScale(scale, scale); postTranslate(tx, ty) }
        canvas.drawBitmap(b, m, bmpPaint)
        val outside = Path().apply {
            fillType = Path.FillType.EVEN_ODD
            addRect(0f, 0f, width.toFloat(), height.toFloat(), Path.Direction.CW)
            addRect(frame, Path.Direction.CW)
        }
        canvas.drawPath(outside, dim)
        canvas.drawRect(frame, border)
    }

    /** The part of the bitmap inside the frame, scaled to [w]×[h]. */
    fun framed(w: Int, h: Int): Bitmap? {
        val b = bitmap ?: return null
        val src = Rect(
            ((frame.left - tx) / scale).toInt(), ((frame.top - ty) / scale).toInt(),
            ((frame.right - tx) / scale).toInt(), ((frame.bottom - ty) / scale).toInt(),
        )
        src.intersect(0, 0, b.width, b.height)
        val out = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        Canvas(out).drawBitmap(b, src, Rect(0, 0, w, h), Paint(Paint.FILTER_BITMAP_FLAG))
        return out
    }
}
