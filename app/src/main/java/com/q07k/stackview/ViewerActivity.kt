package com.q07k.stackview

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView

/**
 * One episode's images, joined top to bottom at 100%. A tap shows or hides
 * the bars (title and progress on top, previous / list / next below); they
 * hide while scrolling down and come back at the end.
 */
class ViewerActivity : Activity() {
    private val reading by lazy { Reading(this) }
    private lateinit var stack: StackView
    private lateinit var tree: Uri
    private lateinit var episode: Entry
    private var work: Entry? = null
    private var siblings: List<Entry> = emptyList()

    private lateinit var topBar: LinearLayout
    private lateinit var bottomBar: LinearLayout
    private lateinit var percent: TextView
    private lateinit var prev: TextView
    private lateinit var next: TextView
    private var barsShown = true
    private var downSinceShown = 0

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        tree = Uri.parse(intent.getStringExtra(TREE))
        val docId = intent.getStringExtra(FOLDER) ?: return finish()
        episode = Entry(intent.getStringExtra(NAME) ?: "", docId, Uri.EMPTY, isDir = true)
        work = intent.getStringExtra(WORK)?.let { Entry(intent.getStringExtra(WORK_NAME) ?: "", it, Uri.EMPTY, isDir = true) }

        val root = FrameLayout(this).apply { setBackgroundColor(C.VIEWER_BG) }
        stack = StackView(this)
        root.addView(stack)
        val message = label("", 16f, Color.LTGRAY).apply { gravity = Gravity.CENTER }
        root.addView(message, FrameLayout.LayoutParams(MATCH, MATCH))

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
        work?.let { titles.addView(label(it.name, 12f, 0xB3FFFFFF.toInt())) }
        titles.addView(label(episode.name, 16f, Color.WHITE, bold = true))
        topBar.addView(titles, lp(0, WRAP, 1f))
        percent = label("", 13f, 0xB3FFFFFF.toInt()).apply { setPadding(dp(8), 0, dp(16), 0) }
        topBar.addView(percent)
        root.addView(topBar, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.TOP))

        bottomBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setBackgroundColor(C.BAR)
        }
        prev = barButton("‹  이전화") { go(-1) }
        next = barButton("다음화  ›") { go(1) }
        bottomBar.addView(prev, lp(0, dp(56), 1f))
        bottomBar.addView(barButton("목록") { openList() }, lp(0, dp(56), 1f))
        bottomBar.addView(next, lp(0, dp(56), 1f))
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

        val saved = savedInstanceState?.getInt(POS_Y)
        val startY = saved ?: if (reading.done(docId)) 0 else reading.pos(docId)
        Thread {
            val images = runCatching { Docs.listing(contentResolver, tree, docId).images }
            val sibs = work?.let { w -> runCatching { Docs.listing(contentResolver, tree, w.docId).folders }.getOrDefault(emptyList()) }
            runOnUiThread {
                if (isFinishing) return@runOnUiThread
                siblings = sibs ?: emptyList()
                updateNav()
                images.onSuccess {
                    if (it.isEmpty()) message.text = "이 폴더에 사진이 없어요." else stack.show(it.map { e -> e.uri }, startY)
                }.onFailure { message.text = "폴더를 읽을 수 없어요." }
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
        val target = siblings.getOrNull(index() + step) ?: return
        save()
        startActivity(intent(this, tree, target, work))
        finish()
        overridePendingTransition(0, 0)
    }

    private fun openList() {
        val w = work
        if (w == null) {
            finish()
            return
        }
        startActivity(Intent(this, WorkActivity::class.java)
            .putExtra(WorkActivity.TREE, tree.toString())
            .putExtra(WorkActivity.FOLDER, w.docId)
            .putExtra(WorkActivity.NAME, w.name)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP))
        finish()
    }

    private fun save() {
        if (!stack.ready) return
        reading.save(episode.docId, stack.posY, stack.fraction)
        reading.opened(work?.docId ?: episode.docId, episode.docId)
    }

    override fun onPause() {
        super.onPause()
        save()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt(POS_Y, stack.posY)
    }

    companion object {
        const val TREE = "tree"
        const val FOLDER = "folder"
        const val NAME = "name"
        const val WORK = "work"
        const val WORK_NAME = "workName"
        private const val POS_Y = "posY"

        fun intent(context: Context, tree: Uri, episode: Entry, work: Entry?): Intent =
            Intent(context, ViewerActivity::class.java)
                .putExtra(TREE, tree.toString())
                .putExtra(FOLDER, episode.docId)
                .putExtra(NAME, episode.name)
                .apply { work?.let { putExtra(WORK, it.docId).putExtra(WORK_NAME, it.name) } }
    }
}
