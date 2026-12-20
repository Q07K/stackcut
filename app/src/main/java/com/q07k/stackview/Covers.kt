package com.q07k.stackview

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapRegionDecoder
import android.graphics.Rect
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.LruCache
import android.widget.ImageView
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.Executors

/**
 * Folder thumbnails, 3:4. One the user chose (saved in app storage) wins;
 * otherwise the top of the folder's first image, or of its first episode's.
 */
object Covers {
    private const val WIDTH = 480
    private val memory = object : LruCache<String, Bitmap>(24 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Bitmap) = value.byteCount
    }
    private val worker = Executors.newFixedThreadPool(2)
    private val main = Handler(Looper.getMainLooper())

    private fun key(docId: String) = MessageDigest.getInstance("SHA-1").digest(docId.toByteArray())
        .joinToString("") { "%02x".format(it) }

    /** Where the user's chosen thumbnail for [docId] is kept. */
    fun customFile(context: Context, docId: String) = File(File(context.filesDir, "covers").apply { mkdirs() }, key(docId) + ".jpg")

    fun hasCustom(context: Context, docId: String) = customFile(context, docId).exists()

    fun saveCustom(context: Context, docId: String, bitmap: Bitmap) {
        customFile(context, docId).outputStream().use { bitmap.compress(Bitmap.CompressFormat.JPEG, 90, it) }
        memory.remove(docId)
    }

    fun clearCustom(context: Context, docId: String) {
        customFile(context, docId).delete()
        memory.remove(docId)
    }

    /** Shows the thumbnail of [folder] in [view], loading it off the main thread. */
    fun into(view: ImageView, tree: Uri, folder: Entry) {
        view.tag = folder.docId
        memory.get(folder.docId)?.let { view.setImageBitmap(it); return }
        view.setImageDrawable(null)
        val context = view.context.applicationContext
        worker.execute {
            val bmp = runCatching { load(context, tree, folder) }.getOrNull() ?: return@execute
            memory.put(folder.docId, bmp)
            main.post { if (view.tag == folder.docId) view.setImageBitmap(bmp) }
        }
    }

    private fun load(context: Context, tree: Uri, folder: Entry): Bitmap? {
        customFile(context, folder.docId).takeIf { it.exists() }?.let { return BitmapFactory.decodeFile(it.path) }
        val image = firstImage(context, tree, folder.docId) ?: return null
        return topOf(context, image)
    }

    private fun firstImage(context: Context, tree: Uri, docId: String): Uri? {
        val listing = Docs.listing(context.contentResolver, tree, docId)
        listing.images.firstOrNull()?.let { return it.uri }
        val first = listing.folders.firstOrNull() ?: return null
        return Docs.listing(context.contentResolver, tree, first.docId).images.firstOrNull()?.uri
    }

    /** The top 3:4 of [image], scaled down to about [WIDTH] px wide. */
    @Suppress("DEPRECATION")
    fun topOf(context: Context, image: Uri): Bitmap? {
        context.contentResolver.openFileDescriptor(image, "r")?.use { pfd ->
            val decoder = if (Build.VERSION.SDK_INT >= 31) BitmapRegionDecoder.newInstance(pfd)
            else BitmapRegionDecoder.newInstance(pfd.fileDescriptor, false)
            decoder ?: return null
            try {
                val w = decoder.width
                val h = minOf(decoder.height, w * 4 / 3)
                var sample = 1
                while (w / (sample * 2) >= WIDTH) sample *= 2
                return decoder.decodeRegion(Rect(0, 0, w, h), BitmapFactory.Options().apply { inSampleSize = sample })
            } finally {
                decoder.recycle()
            }
        }
        return null
    }
}
