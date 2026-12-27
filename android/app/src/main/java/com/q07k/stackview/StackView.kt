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
import android.os.ParcelFileDescriptor
import android.util.LruCache
import android.view.GestureDetector
import android.view.MotionEvent
import android.view.View
import android.widget.OverScroller
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.roundToInt

/**
 * Images stacked top to bottom at 100% (one image pixel is one screen pixel),
 * or, with [fit], scaled so the widest image fills the view's width.
 * Only the rows near the screen are decoded, in tiles, so images tens of
 * thousands of pixels tall scroll without loading whole.
 */
class StackView(context: Context) : View(context) {
    private var uris: List<Uri> = emptyList()
    @Volatile private var layout = StackLayout(IntArray(0), IntArray(0), TILE_ROWS)

    /** Scroll position in screen px: scaled content x / y at the view's left / top edge. */
    private var posX = 0
    private var posY = 0
    private var pendingRow = 0

    /** Screen px per image px: 1 at 100%, view width / image width when fitted. */
    private var scale = 1f

    /** Fit the images to the view's width instead of showing them at 100%. Keeps the image row at the top in place. */
    var fit = false
        set(v) {
            if (field == v) return
            field = v
            rescale()
        }

    /** The image row (image px, not screen px) at the view's top; the same at 100% and fitted. */
    val row: Int get() = (posY / scale).toInt()

    private fun targetScale() = if (fit && width > 0 && layout.width > 0) width.toFloat() / layout.width else 1f

    private fun rescale() {
        val s = targetScale()
        if (s == scale) return
        val r = posY / scale
        scale = s
        posY = (r * s).roundToInt()
        centerPending = true
        place()
        invalidate()
        onMove(0)
    }

    var padTop = 0
        set(v) { field = v; clamp(); invalidate() }
    var padBottom = 0
        set(v) { field = v; clamp(); invalidate() }

    private val cache = object : LruCache<Tile, Bitmap>((Runtime.getRuntime().maxMemory() / 4).toInt()) {
        override fun sizeOf(key: Tile, value: Bitmap) = value.byteCount
    }

    /** An open image: the decoder reads from [file], so both close together. */
    private class Source(val decoder: BitmapRegionDecoder, val file: ParcelFileDescriptor) {
        fun close() {
            decoder.recycle()
            runCatching { file.close() }
        }
    }

    // Touched only on the decode thread.
    private val sources = LinkedHashMap<Int, Source>(8, 0.75f, true)
    private var worker: ExecutorService = Executors.newSingleThreadExecutor()

    /** Tiles asked for and not yet decoded or dropped. Guarded by itself. */
    private val requested = HashSet<Tile>()
    /** Tiles waiting for the decode thread. Guarded by [requested]. */
    private val waiting = ArrayList<Tile>()
    /** True while a drain job is queued or running. Guarded by [requested]. */
    private var draining = false

    /** Content rows worth decoding right now; read by the decode thread to skip stale work. */
    @Volatile private var wantFrom = 0
    @Volatile private var wantTo = 0

    private val placeholder = Paint().apply { color = 0xFF2A2F3A.toInt() }
    private val bitmapPaint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val dst = Rect()
    private val scroller = OverScroller(context)
    private val gestures = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent): Boolean {
            scroller.forceFinished(true)
            return true
        }

        override fun onSingleTapConfirmed(e: MotionEvent): Boolean {
            onTap()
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

    /** Shows [images] (already in order) from the top, or from image row [startRow] (see [row]) when restoring. */
    fun show(images: List<Uri>, startRow: Int = 0) {
        uris = images
        pendingRow = startRow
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
                scale = targetScale()
                posY = (pendingRow * scale).roundToInt()
                centerPending = true
                place()
                invalidate()
                onMove(0)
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
            val before = posY
            posX = scroller.currX
            posY = scroller.currY
            moved(posY - before)
            postInvalidateOnAnimation()
        }
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        rescale()
        place()
    }

    private fun moveTo(x: Int, y: Int) {
        val before = posY
        posX = x
        posY = y
        clamp()
        invalidate()
        moved(posY - before)
    }

    /** Jumps to [fraction] (0..1) of the way down, stopping any fling. */
    fun seek(fraction: Float) {
        scroller.forceFinished(true)
        moveTo(posX, (maxY() * fraction).roundToInt())
    }

    /** Called on a single tap. */
    var onTap: () -> Unit = {}

    /** Called after the view scrolled vertically by [dy] px (positive = down the page). */
    var onMove: (dy: Int) -> Unit = {}

    private fun moved(dy: Int) {
        if (dy != 0) onMove(dy)
    }

    /** True once the images are measured and laid out. */
    val ready: Boolean get() = layout.count > 0

    /** How far down the stack, 0..1. */
    val fraction: Float get() = if (maxY() == 0) (if (ready) 1f else 0f) else posY.toFloat() / maxY()

    /** True when scrolled to the very bottom. */
    val atEnd: Boolean get() = ready && posY >= maxY()

    private fun scaledWidth() = (layout.width * scale).roundToInt()
    private fun scaledHeight() = (layout.height * scale).roundToInt()
    private fun maxX() = maxOf(0, scaledWidth() - width)
    private fun maxY() = maxOf(0, padTop + scaledHeight() + padBottom - height)

    private fun clamp() {
        posX = posX.coerceIn(0, maxX())
        posY = posY.coerceIn(0, maxY())
    }

    override fun onDraw(canvas: Canvas) {
        if (layout.count == 0) return
        val s = scale
        // Scaled content y at the view's top edge, and the visible image rows.
        val origin = posY - padTop
        val top = floor(origin / s).toInt()
        val bottom = ceil((origin + height) / s).toInt()
        val screenRows = ceil(height / s).toInt()
        wantFrom = top - screenRows
        wantTo = bottom + 2 * screenRows

        // Tile edges are rounded to whole screen pixels, so neighbouring tiles meet without a seam when scaled.
        val cw = maxOf(width, scaledWidth())
        for (tile in layout.tilesBetween(top, bottom)) {
            val w = layout.imageWidth(tile.image) * s
            val left = (cw - w) / 2f - posX
            val y = layout.imageTop(tile.image)
            dst.set(left.roundToInt(), ((y + tile.top) * s - origin).roundToInt(), (left + w).roundToInt(), ((y + tile.bottom) * s - origin).roundToInt())
            val bmp = cache.get(tile)
            if (bmp != null) {
                canvas.drawBitmap(bmp, null, dst, bitmapPaint)
            } else {
                canvas.drawRect(dst, placeholder)
                request(tile)
            }
        }
        // Decode one screen above and two below, so scrolling rarely shows gray.
        for (tile in layout.tilesBetween(wantFrom, top) + layout.tilesBetween(bottom, wantTo)) {
            if (cache.get(tile) == null) request(tile)
        }
    }

    private fun request(tile: Tile) {
        synchronized(requested) {
            if (!requested.add(tile)) return
            waiting += tile
            if (draining) return
            draining = true
        }
        worker.execute { drain() }
    }

    /**
     * Decode thread: takes everything waiting, drops what scrolled out of
     * reach, and decodes the rest a band at a time (see [bands]).
     */
    private fun drain() {
        while (true) {
            val batch = synchronized(requested) {
                if (waiting.isEmpty()) {
                    draining = false
                    return
                }
                ArrayList(waiting).also { waiting.clear() }
            }
            val geometry = layout // read once: replaced only on the UI thread
            for (band in bands(batch) { MAX_BAND_PIXELS / maxOf(geometry.imageWidth(it), 1) }) {
                val wanted = band.filter { t ->
                    val y = geometry.imageTop(t.image)
                    y + t.bottom > wantFrom && y + t.top < wantTo
                }
                val decoded = if (wanted.isEmpty()) emptyList() else runCatching { decodeBand(wanted, geometry) }.getOrDefault(emptyList())
                post {
                    synchronized(requested) { requested.removeAll(band.toSet()) }
                    for ((t, bmp) in decoded) cache.put(t, bmp)
                    invalidate()
                }
            }
        }
    }

    /** Decode thread only. Decodes the rows of [band] (touching tiles of one image) in one call. */
    private fun decodeBand(band: List<Tile>, geometry: StackLayout): List<Pair<Tile, Bitmap>> {
        val image = band.first().image
        val width = geometry.imageWidth(image)
        val source = sources[image] ?: open(uris[image])?.also {
            sources[image] = it
            if (sources.size > MAX_SOURCES) {
                val eldest = sources.entries.first()
                eldest.value.close()
                sources.remove(eldest.key)
            }
        } ?: return emptyList()
        val top = band.first().top
        val opts = BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.ARGB_8888 }
        val strip = source.decoder.decodeRegion(Rect(0, top, width, band.last().bottom), opts) ?: return emptyList()
        if (band.size == 1) return listOf(band[0] to strip)
        val out = band.map { t -> t to Bitmap.createBitmap(strip, 0, t.top - top, strip.width, t.bottom - t.top) }
        strip.recycle()
        return out
    }

    /** Opens by file descriptor: the decoder then reads the file in place instead of copying it all into memory. */
    @Suppress("DEPRECATION")
    private fun open(uri: Uri): Source? {
        val file = context.contentResolver.openFileDescriptor(uri, "r") ?: return null
        return runCatching {
            val decoder = if (Build.VERSION.SDK_INT >= 31) BitmapRegionDecoder.newInstance(file)
            else BitmapRegionDecoder.newInstance(file.fileDescriptor, false)
            Source(decoder!!, file)
        }.onFailure { runCatching { file.close() } }.getOrNull()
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
                sources.values.forEach { it.close() }
                sources.clear()
            }
            closer.shutdown()
        }
        cache.evictAll()
        synchronized(requested) {
            requested.clear()
            waiting.clear()
            draining = false
        }
    }

    companion object {
        const val TILE_ROWS = 512
        private const val MAX_SOURCES = 4
        /** Largest strip decoded in one call: 8 M pixels, 32 MB at 4 bytes a pixel. */
        private const val MAX_BAND_PIXELS = 8 * 1024 * 1024
    }
}
