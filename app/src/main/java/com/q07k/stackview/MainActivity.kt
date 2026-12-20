package com.q07k.stackview

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.net.Uri
import android.os.Bundle
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.TextView

/** The folder list: sub-folders of the picked folder, sorted by name. */
class MainActivity : Activity() {
    private val prefs by lazy { getSharedPreferences("stackview", Context.MODE_PRIVATE) }
    private lateinit var sortButton: Button
    private lateinit var message: TextView
    private lateinit var list: ListView
    private var folders: List<Entry> = emptyList()

    private var tree: Uri?
        get() = prefs.getString("tree", null)?.let(Uri::parse)
        set(v) = prefs.edit().putString("tree", v?.toString()).apply()

    private var descending: Boolean
        get() = prefs.getBoolean("descending", false)
        set(v) = prefs.edit().putBoolean("descending", v).apply()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(BG)
        }
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), dp(8), dp(8), dp(8))
        }
        bar.addView(TextView(this).apply {
            text = getString(R.string.app_name)
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f)
            typeface = Typeface.DEFAULT_BOLD
        }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        sortButton = Button(this).apply { setOnClickListener { descending = !descending; show() } }
        bar.addView(sortButton)
        bar.addView(Button(this).apply {
            text = "폴더 선택"
            setOnClickListener { pick() }
        })
        root.addView(bar)

        message = TextView(this).apply {
            setTextColor(Color.LTGRAY)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
            setPadding(dp(16), dp(24), dp(16), dp(24))
        }
        root.addView(message)

        list = ListView(this).apply {
            clipToPadding = false
            setOnItemClickListener { _, _, pos, _ -> open(folders[pos]) }
        }
        root.addView(list, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))

        setContentView(root)
        edgeToEdge(root) { b ->
            bar.setPadding(dp(16) + b.left, dp(8) + b.top, dp(8) + b.right, dp(8))
            list.setPadding(b.left, 0, b.right, b.bottom)
        }
    }

    override fun onResume() {
        super.onResume()
        load()
    }

    private fun load() {
        val t = tree
        if (t == null || !Docs.canRead(contentResolver, t)) {
            folders = emptyList()
            show("사진 폴더들이 들어 있는 상위 폴더를 골라 주세요.")
            return
        }
        Thread {
            val result = runCatching { Docs.folders(contentResolver, t) }
            runOnUiThread {
                if (isFinishing) return@runOnUiThread
                result.onSuccess { folders = it; show() }
                    .onFailure { folders = emptyList(); show("폴더를 읽을 수 없어요. 폴더를 다시 골라 주세요.") }
            }
        }.start()
    }

    /** Shows [folders] in the current order, or [note] when there is nothing to list. */
    private fun show(note: String? = null) {
        sortButton.text = if (descending) "이름 ↓" else "이름 ↑"
        folders = sortFolders(folders, descending) { it.name }
        list.adapter = object : ArrayAdapter<Entry>(this, android.R.layout.simple_list_item_1, folders) {
            override fun getView(position: Int, convertView: View?, parent: ViewGroup): View =
                (super.getView(position, convertView, parent) as TextView).apply {
                    text = getItem(position)?.name
                    setTextColor(Color.WHITE)
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
                }
        }
        val text = note ?: if (folders.isEmpty()) "이 폴더 안에 하위 폴더가 없어요." else null
        message.text = text
        message.visibility = if (text == null) View.GONE else View.VISIBLE
    }

    private fun pick() {
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), PICK)
    }

    @Deprecated("Activity result API needs AndroidX; this app has no dependencies.")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        val picked = data?.data
        if (requestCode != PICK || resultCode != RESULT_OK || picked == null) return
        tree?.let { old ->
            if (old != picked) runCatching {
                contentResolver.releasePersistableUriPermission(old, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        }
        contentResolver.takePersistableUriPermission(picked, Intent.FLAG_GRANT_READ_URI_PERMISSION)
        tree = picked
        // onResume runs next and loads the new folder.
    }

    private fun open(folder: Entry) {
        startActivity(Intent(this, ViewerActivity::class.java)
            .putExtra(ViewerActivity.TREE, tree.toString())
            .putExtra(ViewerActivity.FOLDER, folder.docId))
    }

    private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()

    companion object {
        private const val PICK = 1
        const val BG = 0xFF14171F.toInt()
    }
}
