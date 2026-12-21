package com.q07k.stackview

import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.os.Bundle

/** Long-press menu on a folder: pick an image for its thumbnail, or go back to the default. */
abstract class CoverMenuActivity : Activity() {
    private var coverTarget: String? = null

    /** Called after a thumbnail was cleared, so the screen can redraw. */
    protected abstract fun coversChanged()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        coverTarget = savedInstanceState?.getString("coverTarget")
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putString("coverTarget", coverTarget)
    }

    protected fun coverMenu(folder: Entry) {
        val custom = Covers.hasCustom(this, folder.docId)
        val items = if (custom) arrayOf("썸네일 지정", "기본 썸네일로") else arrayOf("썸네일 지정")
        AlertDialog.Builder(this)
            .setTitle(folder.name)
            .setItems(items) { _, which ->
                if (which == 0) {
                    coverTarget = folder.docId
                    startActivityForResult(
                        Intent(Intent.ACTION_OPEN_DOCUMENT).setType("image/*").addCategory(Intent.CATEGORY_OPENABLE),
                        PICK_COVER,
                    )
                } else {
                    Covers.clearCustom(this, folder.docId)
                    coversChanged()
                }
            }
            .show()
    }

    @Deprecated("Activity result API needs AndroidX; this app has no dependencies.")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        val picked = data?.data
        if (requestCode != PICK_COVER || resultCode != RESULT_OK || picked == null) return
        val target = coverTarget ?: return
        startActivity(Intent(this, CoverActivity::class.java)
            .putExtra(CoverActivity.IMAGE, picked.toString())
            .putExtra(CoverActivity.FOLDER, target))
    }

    companion object {
        const val PICK_COVER = 2
    }
}
