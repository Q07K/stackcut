package com.q07k.stackview

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapRegionDecoder
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.net.Uri
import android.os.Build
import android.util.LruCache
import android.view.GestureDetector
import android.view.MotionEvent
import android.view.View
import android.widget.OverScroller
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * Images stacked top to bottom at 100%: one image pixel is one screen pixel.
 * Only the rows near the screen are decoded, in tiles, so images tens of
 * thousands of pixels tall scroll without loading whole.
 */
class StackView(context: Context) : View(context) {
    private var uris: List<Uri> = emptyList()
    private var layout = StackLayout(IntArray(0), IntArray(0), TILE_ROWS)

    /** Scroll position in px: content x / y at the view's left / top edge. */
    var posX = 0
        private set
    var posY = 0
        private set
    private var pendingY = 0

    var padTop = 0
        set(v) { field = v; clamp(); invalidate() }
    var padBottom = 0
        set(v) { field = v; clamp(); invalidate() }

    private val cache = object : LruCache<Tile, Bitmap>((Runtime.getRuntime().maxMemory() / 4).toInt()) {
        override fun sizeOf(key: Tile, value: Bitmap) = value.byteCount
    }

    // Touched only on the decode thread.
    private val decoders = LinkedHashMap<Int, BitmapRegionDecoder>(8, 0.75f, true)
    private var worker: ExecutorService = Executors.newSingleThreadExecutor()
    private val queued = HashSet<Tile>() // UI thread only

    /** Content rows worth decoding right now; read by the decode thread to skip stale work. */
    @Volatile private var wantFrom = 0
    @Volatile private var wantTo = 0

    private val placeholder = Paint().apply { color = 0xFF2A2F3A.toInt() }
    private val scroller = OverScroller(context)
    private val gestures = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent): Boolean {
            scroller.forceFinished(true)
            return true
        }

        override fun onScroll(e1: MotionEvent?, e2: MotionEvent, dx: Float, dy: Float): Boolean {
            moveTo(posX + dx.toInt(), posY + dy.toInt())
            return true
        }

        override fun onFling(e1: MotionEvent?, e2: MotionEvent, vx: Float, vy: Float): Boolean {
            scroller.fling(posX, posY, -vx.toInt(), -vy.toInt(), 0, maxX(), 0, maxY())
            postInvalidateOnAnimation()
            return true
        }
    })

    /** Shows [images] (already in order) from the top, or from [startY] when restoring. */
    fun show(images: List<Uri>, startY: Int = 0) {
        uris = images
        pendingY = startY
        worker.execute {
            val widths = IntArray(images.size)
            val heights = IntArray(images.size)
            for ((i, uri) in images.withIndex()) {
                val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                runCatching { context.contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, o) } }
                // An unreadable file takes no space instead of breaking the stack.
                widths[i] = maxOf(o.outWidth, 0)
                heights[i] = maxOf(o.outHeight, 0)
            }
            post {
                layout = StackLayout(widths, heights, TILE_ROWS)
                posY = pendingY
                centerPending = true
                place()
                invalidate()
            }
        }
    }

    /** True until the first horizontal position is set for the current images. */
    private var centerPending = false

    /**
     * Keeps the position in range. The first time both the images and the view
     * size are known, starts horizontally centred: when one image is wider than
     * the screen, the screen-wide ones then sit exactly on screen.
     */
    private fun place() {
        if (centerPending && width > 0 && layout.count > 0) {
            posX = maxX() / 2
            centerPending = false
        }
        clamp()
    }

    override fun onTouchEvent(event: MotionEvent): Boolean = gestures.onTouchEvent(event) || super.onTouchEvent(event)

    override fun computeScroll() {
        if (scroller.computeScrollOffset()) {
            posX = scroller.currX
            posY = scroller.currY
            postInvalidateOnAnimation()
        }
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        place()
    }

    private fun moveTo(x: Int, y: Int) {
        posX = x
        posY = y
        clamp()
        invalidate()
    }

    private fun contentWidth() = maxOf(width, layout.width)
    private fun maxX() = maxOf(0, layout.width - width)
    private fun maxY() = maxOf(0, padTop + layout.height + padBottom - height)

    private fun clamp() {
        posX = posX.coerceIn(0, maxX())
        posY = posY.coerceIn(0, maxY())
    }

    override fun onDraw(canvas: Canvas) {
        if (layout.count == 0) return
        // Content row at the view's top edge, and the visible content rows.
        val top = posY - padTop
        val bottom = top + height
        wantFrom = top - height
        wantTo = bottom + height

        canvas.save()
        canvas.translate(-posX.toFloat(), -top.toFloat())
        val cw = contentWidth()
        for (tile in layout.tilesBetween(top, bottom)) {
            val x = ((cw - layout.imageWidth(tile.image)) / 2).toFloat()
            val y = (layout.imageTop(tile.image) + tile.top).toFloat()
            val bmp = cache.get(tile)
            if (bmp != null) {
                canvas.drawBitmap(bmp, x, y, null)
            } else {
                canvas.drawRect(x, y, x + layout.imageWidth(tile.image), y + (tile.bottom - tile.top), placeholder)
                request(tile)
            }
        }
        canvas.restore()
        // Decode one screen ahead in each direction so scrolling rarely shows gray.
        for (tile in layout.tilesBetween(wantFrom, top) + layout.tilesBetween(bottom, wantTo)) {
            if (cache.get(tile) == null) request(tile)
        }
    }

    private fun request(tile: Tile) {
        if (!queued.add(tile)) return
        val uri = uris[tile.image]
        val width = layout.imageWidth(tile.image)
        val imageTop = layout.imageTop(tile.image)
        worker.execute {
            val wanted = imageTop + tile.bottom > wantFrom && imageTop + tile.top < wantTo
            val bmp = if (wanted) runCatching { decode(tile, uri, width) }.getOrNull() else null
            post {
                queued.remove(tile)
                if (bmp != null) {
                    cache.put(tile, bmp)
                    invalidate()
                }
            }
        }
    }

    /** Decode thread only. */
    private fun decode(tile: Tile, uri: Uri, width: Int): Bitmap? {
        val decoder = decoders[tile.image] ?: openDecoder(uri)?.also {
            decoders[tile.image] = it
            if (decoders.size > MAX_DECODERS) {
                val eldest = decoders.entries.first()
                eldest.value.recycle()
                decoders.remove(eldest.key)
            }
        } ?: return null
        val opts = BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.ARGB_8888 }
        return decoder.decodeRegion(Rect(0, tile.top, width, tile.bottom), opts)
    }

    @Suppress("DEPRECATION")
    private fun openDecoder(uri: Uri): BitmapRegionDecoder? =
        context.contentResolver.openInputStream(uri)?.use {
            if (Build.VERSION.SDK_INT >= 31) BitmapRegionDecoder.newInstance(it) else BitmapRegionDecoder.newInstance(it, false)
        }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (worker.isShutdown) worker = Executors.newSingleThreadExecutor()
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        worker.shutdownNow()
        // Let any decode in flight finish before closing the decoders it may be using.
        Executors.newSingleThreadExecutor().also { closer ->
            val old = worker
            closer.execute {
                old.awaitTermination(5, java.util.concurrent.TimeUnit.SECONDS)
                decoders.values.forEach { it.recycle() }
                decoders.clear()
            }
            closer.shutdown()
        }
        cache.evictAll()
        queued.clear()
    }

    companion object {
        const val TILE_ROWS = 512
        private const val MAX_DECODERS = 4
    }
}
