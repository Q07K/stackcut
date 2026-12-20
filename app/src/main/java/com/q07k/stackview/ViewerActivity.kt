package com.q07k.stackview

import android.app.Activity
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.util.TypedValue
import android.view.Gravity
import android.widget.FrameLayout
import android.widget.TextView

/** One folder's images, joined top to bottom at 100%. */
class ViewerActivity : Activity() {
    private lateinit var stack: StackView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val tree = Uri.parse(intent.getStringExtra(TREE))
        val folder = intent.getStringExtra(FOLDER) ?: return finish()

        val root = FrameLayout(this).apply { setBackgroundColor(MainActivity.BG) }
        stack = StackView(this)
        root.addView(stack)
        val message = TextView(this).apply {
            setTextColor(Color.LTGRAY)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
            gravity = Gravity.CENTER
        }
        root.addView(message)
        setContentView(root)
        edgeToEdge(root) { b ->
            stack.padTop = b.top
            stack.padBottom = b.bottom
        }

        val startY = savedInstanceState?.getInt(POS_Y) ?: 0
        Thread {
            val result = runCatching { sortImages(Docs.images(contentResolver, tree, folder)) { it.name } }
            runOnUiThread {
                if (isFinishing) return@runOnUiThread
                result.onSuccess { images ->
                    if (images.isEmpty()) message.text = "이 폴더에 사진이 없어요." else stack.show(images.map { it.uri }, startY)
                }.onFailure { message.text = "폴더를 읽을 수 없어요." }
            }
        }.start()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt(POS_Y, stack.posY)
    }

    companion object {
        const val TREE = "tree"
        const val FOLDER = "folder"
        private const val POS_Y = "posY"
    }
}
