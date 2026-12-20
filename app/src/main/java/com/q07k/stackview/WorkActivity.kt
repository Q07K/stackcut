package com.q07k.stackview

import android.graphics.Color
import android.graphics.RenderEffect
import android.graphics.Shader
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

/** 작품: a work's cover on top, then its episodes (one image each). */
class WorkActivity : CoverMenuActivity() {
    private val reading by lazy { Reading(this) }
    private lateinit var tree: Uri
    private lateinit var work: Entry
    private var episodes: List<Entry> = emptyList()
    private var titles: List<String> = emptyList()
    private var newestFirst = false
    private lateinit var body: LinearLayout
    private lateinit var headerCover: ImageView
    private lateinit var headerBg: ImageView
    private lateinit var headText: LinearLayout
    private lateinit var title: TextView
    private lateinit var count: TextView
    private lateinit var buttons: LinearLayout

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        tree = Uri.parse(intent.getStringExtra(TREE))
        val docId = intent.getStringExtra(FOLDER) ?: return finish()
        work = Entry(intent.getStringExtra(NAME) ?: "", docId, Uri.EMPTY, isDir = true)

        val root = FrameLayout(this).apply { setBackgroundColor(C.BG) }
        val scroll = ScrollView(this)
        val column = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        scroll.addView(column)
        root.addView(scroll)

        // Header: the cover blurred across the back, the cover itself in front, title under it.
        val header = FrameLayout(this)
        headerBg = coverView(0).apply {
            if (Build.VERSION.SDK_INT >= 31) setRenderEffect(RenderEffect.createBlurEffect(dp(24).toFloat(), dp(24).toFloat(), Shader.TileMode.CLAMP))
        }
        header.addView(headerBg, FrameLayout.LayoutParams(MATCH, MATCH))
        header.addView(View(this).apply {
            background = GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM, intArrayOf(0x66000000, 0x99000000.toInt(), 0xCC000000.toInt()))
        }, FrameLayout.LayoutParams(MATCH, MATCH))
        headText = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
        }
        headerCover = coverView(dp(8)).apply { elevation = dp(6).toFloat() }
        headText.addView(headerCover, lp(dp(144), dp(192)))
        title = label(work.name, 22f, Color.WHITE, bold = true, lines = 2).apply {
            gravity = Gravity.CENTER
            setPadding(dp(24), dp(18), dp(24), 0)
        }
        count = label("", 13f, 0xCCFFFFFF.toInt()).apply { gravity = Gravity.CENTER; setPadding(0, dp(8), 0, 0) }
        headText.addView(title)
        headText.addView(count)
        header.addView(headText, FrameLayout.LayoutParams(MATCH, WRAP))
        header.setOnLongClickListener { coverMenu(work); true }
        column.addView(header, lp(MATCH, WRAP))

        buttons = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(dp(20), dp(16), dp(20), dp(8))
        }
        column.addView(buttons)
        body = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        column.addView(body)

        // Top bar: clear over the header, turns white with the title once the header scrolls away.
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val back = ImageView(this).apply {
            setImageResource(R.drawable.ic_back)
            setColorFilter(Color.WHITE)
            setPadding(dp(12), dp(12), dp(12), dp(12))
            contentDescription = "뒤로"
            setOnClickListener { finish() }
        }
        bar.addView(back, lp(dp(48), dp(48)).apply { leftMargin = dp(4) })
        val barTitle = label(work.name, 17f, C.TEXT, bold = true).apply { visibility = View.INVISIBLE }
        bar.addView(barTitle, lp(0, WRAP, 1f))
        root.addView(bar, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.TOP))
        setContentView(root)
        edgeToEdge(root) { b ->
            bar.setPadding(b.left, b.top, b.right, 0)
            headText.setPadding(0, b.top + dp(64), 0, dp(28))
            scroll.setPadding(0, 0, 0, b.bottom)
        }
        var solid = false
        scroll.setOnScrollChangeListener { _, _, y, _, _ ->
            val now = y > header.height - bar.height
            if (now == solid) return@setOnScrollChangeListener
            solid = now
            bar.setBackgroundColor(if (now) C.BG else Color.TRANSPARENT)
            back.setColorFilter(if (now) C.TEXT else Color.WHITE)
            barTitle.visibility = if (now) View.VISIBLE else View.INVISIBLE
            darkStatusIcons(now)
        }
        Covers.into(headerCover, tree, work)
        Covers.into(headerBg, tree, work)
    }

    override fun onResume() {
        super.onResume()
        Thread {
            val result = runCatching { Docs.images(contentResolver, tree, work.docId) }
            runOnUiThread {
                if (isFinishing) return@runOnUiThread
                episodes = result.getOrDefault(emptyList())
                titles = episodeTitles(episodes.map { it.name })
                render()
            }
        }.start()
    }

    override fun coversChanged() {
        Covers.into(headerCover, tree, work)
        Covers.into(headerBg, tree, work)
        render()
    }

    private fun render() {
        val done = episodes.count { reading.done(it.docId) }
        count.text = "총 ${episodes.size}화 · ${done}화 읽음"

        buttons.removeAllViews()
        val last = reading.last(work.docId)?.let { id -> episodes.indexOfFirst { it.docId == id } } ?: -1
        buttons.addView(pill("첫화 보기", primary = last < 0) { if (episodes.isNotEmpty()) open(0) }, lp(0, dp(48), 1f))
        if (last >= 0) {
            buttons.addView(pill("${titles[last]} 이어 보기", primary = true) { open(last) }, lp(0, dp(48), 1f).apply { leftMargin = dp(10) })
        }

        body.removeAllViews()
        val head = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(20), dp(18), dp(20), dp(10))
        }
        head.addView(label("전체 ${episodes.size}화", 15f, bold = true), lp(0, WRAP, 1f))
        head.addView(chip(if (newestFirst) "최신순" else "첫화부터") { newestFirst = !newestFirst; render() })
        body.addView(head)

        val order = if (newestFirst) episodes.indices.reversed() else episodes.indices
        order.forEach { i -> body.addView(row(i)) }
    }

    private fun row(i: Int): View {
        val ep = episodes[i]
        val name = titles[i]
        val f = reading.fraction(ep.docId)
        val finished = f >= Reading.DONE
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(20), dp(10), dp(20), dp(10))
            setOnClickListener { open(i) }
            setOnLongClickListener { coverMenu(ep.copy(name = name)); true }
        }
        val thumb = coverView()
        row.addView(thumb, lp(dp(96), dp(72)))
        Covers.into(thumb, tree, ep)
        val text = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(14), 0, 0, 0)
            addView(label(name, 16f, bold = true))
            val state = when {
                finished -> "다 봄"
                f > 0f -> "${(f * 100).toInt()}% 읽음"
                else -> ""
            }
            if (state.isNotEmpty()) addView(label(state, 13f, C.SUB).apply { setPadding(0, dp(6), 0, 0) })
            if (f > 0f && !finished) addView(progressBar(f), lp(dp(120), dp(3)).apply { topMargin = dp(8) })
        }
        row.addView(text, lp(0, WRAP, 1f))
        if (finished) row.alpha = 0.45f
        return row
    }

    private fun open(i: Int) {
        startActivity(ViewerActivity.intent(this, tree, work, episodes[i], titles[i]))
    }

    companion object {
        const val TREE = "tree"
        const val FOLDER = "folder"
        const val NAME = "name"
    }
}
