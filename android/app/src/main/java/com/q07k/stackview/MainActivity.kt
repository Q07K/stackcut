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

/** One top-level folder: a work, its images the episodes (one image per episode). */
data class Shelf(val folder: Entry, val episodes: List<Entry>)

/** A 서재 tab with its own picked folder. 툰 keeps the pref key from before tabs existed. */
enum class Tab(val title: String, val treeKey: String) {
    TOON("툰", "tree"),
    NOVEL("소설", "tree.novel"),
}

/** 서재: the current tab's picked folder, its sub-folders as a 3-column grid of covers. */
class MainActivity : CoverMenuActivity() {
    private val prefs by lazy { getSharedPreferences("stackview", Context.MODE_PRIVATE) }
    private val reading by lazy { Reading(this) }
    private lateinit var body: LinearLayout
    private lateinit var sortChip: TextView
    private lateinit var tabViews: Map<Tab, TextView>
    private var shelves: List<Shelf> = emptyList()
    private var note: String? = null
    private var loads = 0

    private var tab: Tab
        get() = prefs.getString("tab", null)?.let { name -> Tab.entries.firstOrNull { it.name == name } } ?: Tab.TOON
        set(v) = prefs.edit().putString("tab", v.name).apply()

    private fun treeOf(t: Tab): Uri? = prefs.getString(t.treeKey, null)?.let(Uri::parse)

    private var tree: Uri?
        get() = treeOf(tab)
        set(v) = prefs.edit().putString(tab.treeKey, v?.toString()).apply()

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
        bar.addView(label("서재", 22f, bold = true))
        tabViews = Tab.entries.associateWith { t ->
            label(t.title, 17f, bold = true).apply {
                setPadding(dp(8), dp(8), dp(8), dp(8))
                setOnClickListener { switchTo(t) }
            }.also { bar.addView(it, lp(WRAP, WRAP).apply { leftMargin = dp(if (t.ordinal == 0) 10 else 0) }) }
        }
        bar.addView(View(this), lp(0, 0, 1f))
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

    private fun switchTo(t: Tab) {
        if (t == tab) return
        tab = t
        shelves = emptyList()
        note = null
        render()
        load()
    }

    private fun load() {
        val t = tree
        val id = ++loads
        if (t == null || !Docs.canRead(contentResolver, t)) {
            shelves = emptyList()
            note = "${tab.title} 작품 폴더들이 들어 있는 상위 폴더를 골라 주세요."
            render()
            return
        }
        Thread {
            val result = runCatching {
                Docs.folders(contentResolver, t).map { f -> Shelf(f, Docs.images(contentResolver, t, f.docId)) }
            }
            runOnUiThread {
                // A tab switch while reading started a newer load; drop this one.
                if (isFinishing || id != loads) return@runOnUiThread
                result.onSuccess { shelves = it; note = if (it.isEmpty()) "이 폴더 안에 하위 폴더가 없어요." else null }
                    .onFailure { shelves = emptyList(); note = "폴더를 읽을 수 없어요. 폴더를 다시 골라 주세요." }
                render()
            }
        }.start()
    }

    private fun render() {
        sortChip.text = if (descending) "이름순 ↓" else "이름순 ↑"
        tabViews.forEach { (t, v) -> v.setTextColor(if (t == tab) C.TEXT else C.SUB) }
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

    private fun state(s: Shelf): String {
        val done = s.episodes.count { reading.done(it.docId) }
        val last = reading.last(s.folder.docId)?.let { id -> s.episodes.indexOfFirst { it.docId == id } } ?: -1
        return when {
            s.episodes.isNotEmpty() && done == s.episodes.size -> "${s.episodes.size}화 · 다 봄"
            last >= 0 -> "${episodeTitles(s.episodes.map { it.name })[last]} 읽는 중"
            else -> "${s.episodes.size}화 · 새 작품"
        }
    }

    private fun open(s: Shelf) {
        val t = tree ?: return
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
            // The other tab may use the same folder; keep its permission then.
            val inUse = Tab.entries.any { it != tab && treeOf(it) == old }
            if (old != picked && !inUse) runCatching {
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
