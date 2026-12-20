package com.q07k.stackview

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

/** One top-level folder: a work (holds episode folders) or a single episode (holds images). */
data class Shelf(val folder: Entry, val episodes: List<Entry>, val single: Boolean)

/** 서재: the picked folder's sub-folders as a 3-column grid of covers. */
class MainActivity : CoverMenuActivity() {
    private val prefs by lazy { getSharedPreferences("stackview", Context.MODE_PRIVATE) }
    private val reading by lazy { Reading(this) }
    private lateinit var body: LinearLayout
    private lateinit var sortChip: TextView
    private var shelves: List<Shelf> = emptyList()
    private var note: String? = null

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
            setBackgroundColor(C.BG)
        }
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        bar.addView(label("서재", 22f, bold = true), lp(0, WRAP, 1f))
        sortChip = chip("") { descending = !descending; render() }
        bar.addView(sortChip)
        bar.addView(ImageView(this).apply {
            setImageResource(R.drawable.ic_folder)
            setPadding(dp(10), dp(10), dp(10), dp(10))
            contentDescription = "폴더 선택"
            setOnClickListener { pick() }
        }, lp(dp(44), dp(44)).apply { leftMargin = dp(6) })
        root.addView(bar)

        val scroll = ScrollView(this).apply { clipToPadding = false }
        body = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        scroll.addView(body)
        root.addView(scroll, lp(MATCH, 0, 1f))
        setContentView(root)
        edgeToEdge(root, darkIcons = true) { b ->
            bar.setPadding(dp(20) + b.left, dp(12) + b.top, dp(10) + b.right, dp(8))
            scroll.setPadding(b.left, 0, b.right, b.bottom)
        }
    }

    override fun onResume() {
        super.onResume()
        load()
    }

    private fun load() {
        val t = tree
        if (t == null || !Docs.canRead(contentResolver, t)) {
            shelves = emptyList()
            note = "사진 폴더들이 들어 있는 상위 폴더를 골라 주세요."
            render()
            return
        }
        Thread {
            val result = runCatching {
                Docs.folders(contentResolver, t).map { f ->
                    val l = Docs.listing(contentResolver, t, f.docId)
                    Shelf(f, l.folders, single = l.images.isNotEmpty())
                }
            }
            runOnUiThread {
                if (isFinishing) return@runOnUiThread
                result.onSuccess { shelves = it; note = if (it.isEmpty()) "이 폴더 안에 하위 폴더가 없어요." else null }
                    .onFailure { shelves = emptyList(); note = "폴더를 읽을 수 없어요. 폴더를 다시 골라 주세요." }
                render()
            }
        }.start()
    }

    private fun render() {
        sortChip.text = if (descending) "이름순 ↓" else "이름순 ↑"
        body.removeAllViews()
        note?.let {
            body.addView(label(it, 15f, C.SUB, lines = 0).apply { setPadding(dp(20), dp(24), dp(20), dp(24)) })
            body.addView(pill("폴더 선택", primary = true) { pick() }, lp(WRAP, dp(44)).apply { leftMargin = dp(20) })
            return
        }
        val pad = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(8), dp(20), dp(24))
        }
        sortFolders(shelves, descending) { it.folder.name }.chunked(COLUMNS).forEach { rowItems ->
            val row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
            for (i in 0 until COLUMNS) {
                val cell = rowItems.getOrNull(i)?.let { cell(it) } ?: View(this)
                row.addView(cell, lp(0, WRAP, 1f).apply { if (i > 0) leftMargin = dp(10) })
            }
            pad.addView(row, lp(MATCH, WRAP).apply { bottomMargin = dp(18) })
        }
        body.addView(pad)
    }

    /** Cover, title, one line of state. */
    private fun cell(s: Shelf) = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        val cover = coverView()
        addView(AspectFrame(context, 3, 4).apply { addView(cover) }, lp(MATCH, WRAP))
        addView(label(s.folder.name, 14f, bold = true).apply { setPadding(0, dp(8), 0, 0) })
        addView(label(state(s), 12f, C.SUB).apply { setPadding(0, dp(4), 0, 0) })
        tree?.let { Covers.into(cover, it, s.folder) }
        setOnClickListener { open(s) }
        setOnLongClickListener { coverMenu(s.folder); true }
    }

    private fun lastName(s: Shelf): String? = reading.last(s.folder.docId)?.let { id -> s.episodes.firstOrNull { it.docId == id }?.name }

    private fun state(s: Shelf): String {
        if (s.single) {
            val f = reading.fraction(s.folder.docId)
            return when {
                f >= Reading.DONE -> "다 봄"
                f > 0f -> "${(f * 100).toInt()}% 읽는 중"
                else -> "단편"
            }
        }
        val done = s.episodes.count { reading.done(it.docId) }
        return when {
            s.episodes.isNotEmpty() && done == s.episodes.size -> "${s.episodes.size}화 · 다 봄"
            lastName(s) != null -> "${lastName(s)} 읽는 중"
            else -> "${s.episodes.size}화 · 새 작품"
        }
    }

    private fun open(s: Shelf) {
        val t = tree ?: return
        if (s.single) {
            startActivity(ViewerActivity.intent(this, t, s.folder, work = null))
            return
        }
        startActivity(Intent(this, WorkActivity::class.java)
            .putExtra(WorkActivity.TREE, t.toString())
            .putExtra(WorkActivity.FOLDER, s.folder.docId)
            .putExtra(WorkActivity.NAME, s.folder.name))
    }

    override fun coversChanged() = render()

    private fun pick() {
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), PICK_TREE)
    }

    @Deprecated("Activity result API needs AndroidX; this app has no dependencies.")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        val picked = data?.data
        if (requestCode != PICK_TREE || resultCode != RESULT_OK || picked == null) return
        tree?.let { old ->
            if (old != picked) runCatching {
                contentResolver.releasePersistableUriPermission(old, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        }
        contentResolver.takePersistableUriPermission(picked, Intent.FLAG_GRANT_READ_URI_PERMISSION)
        tree = picked
        // onResume runs next and loads the new folder.
    }

    companion object {
        private const val PICK_TREE = 1
        private const val COLUMNS = 3
    }
}

/** A frame that keeps [w]:[h] for its width. */
class AspectFrame(context: Context, private val w: Int, private val h: Int) : FrameLayout(context) {
    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val width = MeasureSpec.getSize(widthMeasureSpec)
        val spec = MeasureSpec.makeMeasureSpec(width * h / w, MeasureSpec.EXACTLY)
        super.onMeasure(widthMeasureSpec, spec)
    }
}
