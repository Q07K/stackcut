package com.q07k.stackview

import android.app.Activity
import android.graphics.Color
import android.os.Build
import android.view.View
import android.view.WindowInsets

/** System bar sizes in px. */
data class Bars(val left: Int, val top: Int, val right: Int, val bottom: Int)

/**
 * Draws behind the status and navigation bars on every Android version (15+
 * forces this anyway) and hands their sizes to [apply], so each screen keeps
 * its content clear of them the same way everywhere.
 */
@Suppress("DEPRECATION")
fun Activity.edgeToEdge(root: View, apply: (Bars) -> Unit) {
    if (Build.VERSION.SDK_INT >= 30) {
        window.setDecorFitsSystemWindows(false)
    } else {
        root.systemUiVisibility = View.SYSTEM_UI_FLAG_LAYOUT_STABLE or
            View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
            View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
    }
    window.statusBarColor = Color.TRANSPARENT
    window.navigationBarColor = Color.TRANSPARENT
    root.setOnApplyWindowInsetsListener { _, insets ->
        val bars = if (Build.VERSION.SDK_INT >= 30) {
            val b = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
            Bars(b.left, b.top, b.right, b.bottom)
        } else {
            Bars(insets.systemWindowInsetLeft, insets.systemWindowInsetTop, insets.systemWindowInsetRight, insets.systemWindowInsetBottom)
        }
        apply(bars)
        insets
    }
}
