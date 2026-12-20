package com.q07k.stackview

import android.content.ContentResolver
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document

/** A file or folder under the picked tree. */
data class Entry(val name: String, val docId: String, val uri: Uri, val isDir: Boolean = false)

/** A folder's contents. A folder with images is an episode; one with only sub-folders is a work. */
data class Listing(val folders: List<Entry>, val images: List<Entry>)

/** Reads the folder the user picked through the system picker (SAF). */
object Docs {
    /** True while the app still holds read access to [tree]. */
    fun canRead(cr: ContentResolver, tree: Uri): Boolean =
        cr.persistedUriPermissions.any { it.uri == tree && it.isReadPermission }

    /** Sub-folders of the picked folder. Throws if the folder can no longer be read. */
    fun folders(cr: ContentResolver, tree: Uri): List<Entry> =
        children(cr, tree, DocumentsContract.getTreeDocumentId(tree)) { it == Document.MIME_TYPE_DIR }

    /** Images directly inside the folder [folderDocId]. */
    fun images(cr: ContentResolver, tree: Uri, folderDocId: String): List<Entry> =
        children(cr, tree, folderDocId) { it.startsWith("image/") }

    /** What a folder holds: sub-folders sorted by name, images in reading order. */
    fun listing(cr: ContentResolver, tree: Uri, folderDocId: String): Listing {
        val folders = ArrayList<Entry>()
        val images = ArrayList<Entry>()
        children(cr, tree, folderDocId) { mime ->
            mime == Document.MIME_TYPE_DIR || mime.startsWith("image/")
        }.forEach { e -> if (e.isDir) folders += e else images += e }
        return Listing(sortFolders(folders, descending = false) { it.name }, sortImages(images) { it.name })
    }

    private fun children(cr: ContentResolver, tree: Uri, parentDocId: String, keep: (String) -> Boolean): List<Entry> {
        val uri = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentDocId)
        val cols = arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE)
        val out = ArrayList<Entry>()
        val cursor = cr.query(uri, cols, null, null, null) ?: error("폴더를 읽을 수 없습니다")
        cursor.use { c ->
            while (c.moveToNext()) {
                val id = c.getString(0) ?: continue
                val name = c.getString(1) ?: continue
                val mime = c.getString(2) ?: continue
                if (keep(mime)) out += Entry(name, id, DocumentsContract.buildDocumentUriUsingTree(tree, id), mime == Document.MIME_TYPE_DIR)
            }
        }
        return out
    }
}
