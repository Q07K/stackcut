package com.q07k.stackview

import android.content.ContentResolver
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document

/** A file or folder under the picked tree. */
data class Entry(val name: String, val docId: String, val uri: Uri, val isDir: Boolean = false)

/**
 * Titles for a work's episodes, given their file names in order. A name with an
 * underscore shows what follows the first one ("000_프롤로그.png" is 프롤로그) and
 * is not counted; the others are 1화, 2화, … counted among themselves.
 */
fun episodeTitles(names: List<String>): List<String> {
    var n = 0
    return names.map { name ->
        val title = name.substringBeforeLast('.').substringAfter('_', "")
        if (title.isNotBlank()) title else "${++n}화"
    }
}

/** Reads the folder the user picked through the system picker (SAF). */
object Docs {
    /** True while the app still holds read access to [tree]. */
    fun canRead(cr: ContentResolver, tree: Uri): Boolean =
        cr.persistedUriPermissions.any { it.uri == tree && it.isReadPermission }

    /** Sub-folders of the picked folder, hidden ones (".thumbnails") left out. Throws if the folder can no longer be read. */
    fun folders(cr: ContentResolver, tree: Uri): List<Entry> =
        children(cr, tree, DocumentsContract.getTreeDocumentId(tree)) { it == Document.MIME_TYPE_DIR }
            .filterNot { it.name.startsWith(".") }

    /** A work's episodes: the images directly inside [folderDocId], one image per episode, in order (000, 001, …). */
    fun images(cr: ContentResolver, tree: Uri, folderDocId: String): List<Entry> =
        sortImages(children(cr, tree, folderDocId) { it.startsWith("image/") }) { it.name }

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
