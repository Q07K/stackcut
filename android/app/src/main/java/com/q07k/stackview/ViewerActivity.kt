package com.q07k.stackview

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.res.ColorStateList
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.provider.DocumentsContract
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.SeekBar
import android.widget.TextView
import kotlin.math.roundToInt

/**
 * One episode (one image) at 100%. A tap shows or hides
 * the bars (title on top; a slider to move through the episode, then previous /
 * list / next below); they hide while scrolling down and come back at the end.
 */
class ViewerActivity : Activity() {
    private val reading by lazy { Reading(this) }
    private val prefs by lazy { getSharedPreferences("stackview", Context.MODE_PRIVATE) }
    private lateinit var stack: StackView
    private lateinit var tree: Uri
    private lateinit var episode: Entry
    private lateinit var work: Entry
    private var siblings: List<Entry> = emptyList()

    private lateinit var topBar: LinearLayout
    private lateinit var bottomBar: LinearLayout
    private lateinit var percent: TextView
    private lateinit var slider: SeekBar
    private lateinit var prev: TextView
    private lateinit var next: TextView
    private var barsShown = true
    private var downSinceShown = 0
    /** True while the slider, not a finger on the page, is what moves the page. */
    private var sliding = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        tree = Uri.parse(intent.getStringExtra(TREE))
        val docId = intent.getStringExtra(EPISODE) ?: return finish()
        val workId = intent.getStringExtra(WORK) ?: return finish()
        episode = Entry(intent.getStringExtra(NAME) ?: "", docId, DocumentsContract.buildDocumentUriUsingTree(tree, docId))
        work = Entry(intent.getStringExtra(WORK_NAME) ?: "", workId, Uri.EMPTY, isDir = true)

        val root = FrameLayout(this).apply { setBackgroundColor(C.VIEWER_BG) }
        stack = StackView(this)
        root.addView(stack)

        topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(C.BAR)
        }
        topBar.addView(ImageView(this).apply {
            setImageResource(R.drawable.ic_back)
            setColorFilter(Color.WHITE)
            setPadding(dp(12), dp(12), dp(12), dp(12))
            contentDescription = "뒤로"
            setOnClickListener { finish() }
        }, lp(dp(48), dp(48)))
        val titles = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        titles.addView(label(work.name, 12f, 0xB3FFFFFF.toInt()))
        titles.addView(label(episode.name, 16f, Color.WHITE, bold = true))
        topBar.addView(titles, lp(0, WRAP, 1f))
        val fitButton = label("폭 맞춤", 13f, Color.WHITE, bold = true).apply {
            gravity = Gravity.CENTER
            setPadding(dp(12), dp(7), dp(12), dp(7))
            contentDescription = "폭 맞춤 / 100%"
        }
        fun showFit(on: Boolean) {
            stack.fit = on
            fitButton.setTextColor(if (on) C.TEXT else Color.WHITE)
            fitButton.background = rounded(if (on) Color.WHITE else Color.TRANSPARENT, dp(16).toFloat(), dp(1), 0x80FFFFFF.toInt())
        }
        showFit(prefs.getBoolean(FIT, false))
        fitButton.setOnClickListener {
            val on = !stack.fit
            prefs.edit().putBoolean(FIT, on).apply()
            showFit(on)
        }
        topBar.addView(fitButton, lp(WRAP, WRAP).apply { leftMargin = dp(8); rightMargin = dp(16) })
        root.addView(topBar, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.TOP))

        bottomBar = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(C.BAR)
            isClickable = true // a touch between the controls must not reach the page
        }
        val place = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(20), 0, dp(8), 0)
        }
        percent = label("", 13f, Color.WHITE, bold = true)
        place.addView(percent, lp(dp(40), WRAP))
        slider = SeekBar(this).apply {
            max = SLIDER_STEPS
            progressTintList = ColorStateList.valueOf(Color.WHITE)
            progressBackgroundTintList = ColorStateList.valueOf(Color.WHITE)
            thumbTintList = ColorStateList.valueOf(Color.WHITE)
            contentDescription = "위치 이동"
            setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
                override fun onProgressChanged(bar: SeekBar, value: Int, fromUser: Boolean) {
                    if (!fromUser) return
                    sliding = true
                    stack.seek(value / SLIDER_STEPS.toFloat())
                    sliding = false
                }

                override fun onStartTrackingTouch(bar: SeekBar) {}
                override fun onStopTrackingTouch(bar: SeekBar) = moved(0)
            })
        }
        place.addView(slider, lp(0, dp(44), 1f))
        bottomBar.addView(place)
        val nav = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        prev = barButton("‹  이전화") { go(-1) }
        next = barButton("다음화  ›") { go(1) }
        nav.addView(prev, lp(0, dp(56), 1f))
        nav.addView(barButton("목록") { openList() }, lp(0, dp(56), 1f))
        nav.addView(next, lp(0, dp(56), 1f))
        bottomBar.addView(nav)
        root.addView(bottomBar, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.BOTTOM))

        setContentView(root)
        edgeToEdge(root) { b ->
            stack.padTop = b.top
            stack.padBottom = b.bottom
            topBar.setPadding(b.left, b.top, b.right, 0)
            bottomBar.setPadding(b.left, 0, b.right, b.bottom)
        }

        stack.onTap = { showBars(!barsShown) }
        stack.onMove = { dy -> moved(dy) }
        updateNav()

        val saved = savedInstanceState?.getInt(ROW)
        val startRow = saved ?: if (reading.done(docId)) 0 else reading.pos(docId)
        stack.show(listOf(episode.uri), startRow)
        Thread {
            val sibs = runCatching { Docs.images(contentResolver, tree, work.docId) }.getOrDefault(emptyList())
            runOnUiThread {
                if (isFinishing) return@runOnUiThread
                siblings = sibs
                updateNav()
            }
        }.start()
    }

    private fun barButton(text: String, onClick: () -> Unit) = label(text, 15f, Color.WHITE, bold = true).apply {
        gravity = Gravity.CENTER
        setOnClickListener { onClick() }
        val out = TypedValue()
        context.theme.resolveAttribute(android.R.attr.selectableItemBackground, out, true)
        if (out.resourceId != 0) foreground = context.getDrawable(out.resourceId)
    }

    private fun index() = siblings.indexOfFirst { it.docId == episode.docId }

    private fun updateNav() {
        val i = index()
        val hasPrev = i > 0
        val hasNext = i >= 0 && i < siblings.size - 1
        prev.isEnabled = hasPrev
        prev.alpha = if (hasPrev) 1f else 0.35f
        next.isEnabled = hasNext
        next.alpha = if (hasNext) 1f else 0.35f
    }

    private fun moved(dy: Int) {
        percent.text = if (stack.ready) "${(stack.fraction * 100).toInt()}%" else ""
        if (sliding) return // the bars stay while the slider is used
        slider.progress = (stack.fraction * SLIDER_STEPS).roundToInt()
        if (stack.atEnd) {
            showBars(true)
            return
        }
        if (dy > 0 && barsShown) {
            downSinceShown += dy
            if (downSinceShown > dp(24)) showBars(false)
        }
    }

    private fun showBars(show: Boolean) {
        barsShown = show
        downSinceShown = 0
        topBar.animate().translationY(if (show) 0f else -topBar.height.toFloat()).setDuration(180).start()
        bottomBar.animate().translationY(if (show) 0f else bottomBar.height.toFloat()).setDuration(180).start()
    }

    private fun go(step: Int) {
        val i = index() + step
        val target = siblings.getOrNull(i) ?: return
        save()
        startActivity(intent(this, tree, work, target, episodeTitles(siblings.map { it.name })[i]))
        finish()
        overridePendingTransition(0, 0)
    }

    private fun openList() {
        startActivity(Intent(this, WorkActivity::class.java)
            .putExtra(WorkActivity.TREE, tree.toString())
            .putExtra(WorkActivity.FOLDER, work.docId)
            .putExtra(WorkActivity.NAME, work.name)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP))
        finish()
    }

    private fun save() {
        if (!stack.ready) return
        reading.save(episode.docId, stack.row, stack.fraction)
        reading.opened(work.docId, episode.docId)
    }

    override fun onPause() {
        super.onPause()
        save()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt(ROW, stack.row)
    }

    companion object {
        const val TREE = "tree"
        const val EPISODE = "episode"
        const val NAME = "name"
        const val WORK = "work"
        const val WORK_NAME = "workName"
        private const val ROW = "row"
        /** Shared preference: fit images to the screen width (true) or show them at 100% (false). Kept across episodes. */
        private const val FIT = "fit"
        private const val SLIDER_STEPS = 10_000

        /** Opens [episode] (one image of [work]) titled [title], e.g. "3화". */
        fun intent(context: Context, tree: Uri, work: Entry, episode: Entry, title: String): Intent =
            Intent(context, ViewerActivity::class.java)
                .putExtra(TREE, tree.toString())
                .putExtra(EPISODE, episode.docId)
                .putExtra(NAME, title)
                .putExtra(WORK, work.docId)
                .putExtra(WORK_NAME, work.name)
    }
}
