package com.q07k.stackview

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Outline
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.ViewOutlineProvider
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView

/** Colours and small view builders shared by the screens. */
object C {
    const val BG = 0xFFFFFFFF.toInt()
    const val TEXT = 0xFF111111.toInt()
    const val SUB = 0xFF8A8A8A.toInt()
    const val LINE = 0xFFEFEFEF.toInt()
    const val CHIP = 0xFFF3F3F3.toInt()
    const val PRIMARY = 0xFF1A1A1A.toInt()
    const val PLACEHOLDER = 0xFFE9E9EC.toInt()
    const val VIEWER_BG = 0xFF000000.toInt()
    const val BAR = 0xF2111111.toInt()
}

fun Context.dp(v: Number): Int = (v.toFloat() * resources.displayMetrics.density).toInt()

fun Context.label(text: CharSequence = "", sp: Float = 14f, color: Int = C.TEXT, bold: Boolean = false, lines: Int = 1) =
    TextView(this).apply {
        this.text = text
        setTextSize(TypedValue.COMPLEX_UNIT_SP, sp)
        setTextColor(color)
        if (bold) typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
        if (lines > 0) {
            maxLines = lines
            ellipsize = TextUtils.TruncateAt.END
        }
        includeFontPadding = false
    }

fun rounded(color: Int, radius: Float, stroke: Int = 0, strokeColor: Int = 0) = GradientDrawable().apply {
    setColor(color)
    cornerRadius = radius
    if (stroke > 0) setStroke(stroke, strokeColor)
}

/** A pill button: filled ([primary]) or outlined. */
fun Context.pill(text: String, primary: Boolean, onClick: () -> Unit) = label(text, 15f, if (primary) Color.WHITE else C.TEXT, bold = true).apply {
    gravity = Gravity.CENTER
    setPadding(dp(16), 0, dp(16), 0)
    val shape = rounded(if (primary) C.PRIMARY else Color.WHITE, dp(10).toFloat(), if (primary) 0 else dp(1), 0xFFD9D9D9.toInt())
    background = RippleDrawable(ColorStateList.valueOf(0x22000000), shape, null)
    setOnClickListener { onClick() }
}

/** A small grey chip, e.g. the sort toggle. */
fun Context.chip(text: String, onClick: () -> Unit) = label(text, 13f, C.TEXT).apply {
    gravity = Gravity.CENTER
    setPadding(dp(12), dp(7), dp(12), dp(7))
    background = RippleDrawable(ColorStateList.valueOf(0x22000000), rounded(C.CHIP, dp(16).toFloat()), null)
    setOnClickListener { onClick() }
}

/** An image with rounded corners and a grey placeholder background. */
fun Context.coverView(radius: Int = dp(6)) = ImageView(this).apply {
    scaleType = ImageView.ScaleType.CENTER_CROP
    setBackgroundColor(C.PLACEHOLDER)
    if (radius > 0) {
        outlineProvider = object : ViewOutlineProvider() {
            override fun getOutline(view: View, outline: Outline) = outline.setRoundRect(0, 0, view.width, view.height, radius.toFloat())
        }
        clipToOutline = true
    }
}

/** A thin progress bar: [fraction] of [color] over [track]. */
fun Context.progressBar(fraction: Float, color: Int = C.PRIMARY, track: Int = C.LINE, height: Int = dp(3)) =
    FrameLayout(this).apply {
        background = rounded(track, height / 2f)
        val fill = View(context).apply { background = rounded(color, height / 2f) }
        addView(fill, FrameLayout.LayoutParams(0, height))
        addOnLayoutChangeListener { v, l, _, r, _, _, _, _, _ ->
            val w = ((r - l) * fraction.coerceIn(0f, 1f)).toInt()
            if (fill.layoutParams.width != w) v.post { fill.layoutParams = fill.layoutParams.apply { width = w } }
        }
        layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, height)
    }

fun lp(w: Int, h: Int, weight: Float = 0f) = LinearLayout.LayoutParams(w, h, weight)
const val MATCH = ViewGroup.LayoutParams.MATCH_PARENT
const val WRAP = ViewGroup.LayoutParams.WRAP_CONTENT
