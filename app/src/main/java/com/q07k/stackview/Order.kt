package com.q07k.stackview

/** Compares names the way Windows Explorer does: case ignored, digit runs by value ("2" < "10"). */
fun naturalCompare(a: String, b: String): Int {
    var i = 0
    var j = 0
    while (i < a.length && j < b.length) {
        if (a[i].isDigit() && b[j].isDigit()) {
            val ei = digitRunEnd(a, i)
            val ej = digitRunEnd(b, j)
            val c = compareDigits(a.substring(i, ei), b.substring(j, ej))
            if (c != 0) return c
            i = ei
            j = ej
        } else {
            val c = a[i].lowercaseChar().compareTo(b[j].lowercaseChar())
            if (c != 0) return c
            i++
            j++
        }
    }
    return (a.length - i).compareTo(b.length - j)
}

/** Folders by name, ascending or descending. */
fun <T> sortFolders(items: List<T>, descending: Boolean, name: (T) -> String): List<T> {
    val asc = items.sortedWith { x, y -> naturalCompare(name(x), name(y)) }
    return if (descending) asc.reversed() else asc
}

/**
 * Images by the number their name starts with ("000", "001", ...). Names that
 * share a number fall back to name order; names without one go last, by name.
 */
fun <T> sortImages(items: List<T>, name: (T) -> String): List<T> =
    items.sortedWith { x, y ->
        val nx = leadingNumber(name(x))
        val ny = leadingNumber(name(y))
        when {
            nx != null && ny != null -> compareDigits(nx, ny).takeIf { it != 0 } ?: naturalCompare(name(x), name(y))
            nx != null -> -1
            ny != null -> 1
            else -> naturalCompare(name(x), name(y))
        }
    }

private fun leadingNumber(s: String): String? {
    val end = digitRunEnd(s, 0)
    return if (end > 0) s.substring(0, end) else null
}

private fun digitRunEnd(s: String, from: Int): Int {
    var k = from
    while (k < s.length && s[k].isDigit()) k++
    return k
}

/** Compares two digit strings by value without overflowing. */
private fun compareDigits(x: String, y: String): Int {
    val a = x.trimStart('0')
    val b = y.trimStart('0')
    return if (a.length != b.length) a.length.compareTo(b.length) else a.compareTo(b)
}
