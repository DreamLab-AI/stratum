# contrast.awk - WCAG 2.2 contrast ratio of sRGB colour pairs.
#
# Usage:  awk -f contrast.awk pairs.txt
#         printf '#1b2a3a #ffffff body text\n' | awk -f contrast.awk
#
# Each input line: FOREGROUND BACKGROUND [LABEL...]
# Colours are #rgb or #rrggbb. Blank lines and lines starting with a
# semicolon are skipped. Anything else in a colour field (a name, rgb(),
# oklch(), a value with alpha) is not computed: the line is printed as
# "unchecked" and the exit status is 2. If no pair at all was read, the
# last line says so and the exit status is 2.
#
# The formulas are the definitions of "relative luminance" and "contrast
# ratio" in WCAG 2.2 (W3C Recommendation, 12 December 2024):
#   L = 0.2126 R + 0.7152 G + 0.0722 B, where for each channel c = C8bit/255,
#   C = c/12.92 if c <= 0.04045, otherwise ((c + 0.055)/1.055)^2.4;
#   ratio = (L1 + 0.05)/(L2 + 0.05), L1 the lighter.
#
# Output, tab separated: ratio, text, large, non-text, fg, bg, label.
# The ratio is cut to two decimal places, never rounded up. "text" is the
# 4.5:1 of success criterion 1.4.3, "large" its 3:1 for large-scale text,
# "non-text" the 3:1 of 1.4.11. Each is "pass" or "FAIL" on the unrounded
# ratio. Whether a criterion applies to the pair is for the reader to say.
#
# Portable awk only (no strtonum, no gensub, no tolower). Checked with
# mawk 1.3.4 and gawk 5.4.1. gawk --lint reports nothing about the program,
# and on the files it was checked with only that an empty file is empty.
# A NUL byte in a colour field makes the line "unchecked" under both.
#
# `stratum-uiux contrast` (commands/uiux in the Stratum repository) is the
# same calculation in Rust and prints the same table. The skill uses it
# where it is installed, and this script where it is not.

# The value of two hexadecimal digits, or -1. Each character is looked up
# by itself: tolower() is not used, because mawk 1.3.4 returns bytes of an
# earlier string after a NUL byte in its argument.
function hexval(s,    i, c, d, v) {
    if (length(s) != 2) return -1
    v = 0
    for (i = 1; i <= 2; i++) {
        c = substr(s, i, 1)
        d = index("0123456789abcdef", c)
        if (d == 0) d = index("0123456789ABCDEF", c)
        if (d == 0) return -1
        v = v * 16 + d - 1
    }
    return v
}

function channel(v,    c) {
    c = v / 255
    if (c <= 0.04045) return c / 12.92
    return ((c + 0.055) / 1.055) ^ 2.4
}

# Sets RGB[1..3]; returns 0 when the colour is not #rgb or #rrggbb.
function parse(colour,    s, len, i, v) {
    s = colour ""
    len = length(s)
    if (len != 4 && len != 7) return 0
    if (substr(s, 1, 1) != "#") return 0
    if (len == 4)
        s = "#" substr(s, 2, 1) substr(s, 2, 1) substr(s, 3, 1) substr(s, 3, 1) substr(s, 4, 1) substr(s, 4, 1)
    for (i = 1; i <= 3; i++) {
        v = hexval(substr(s, 2 * i, 2))
        if (v < 0) return 0
        RGB[i] = v
    }
    return 1
}

function luminance() {
    return 0.2126 * channel(RGB[1]) + 0.7152 * channel(RGB[2]) + 0.0722 * channel(RGB[3])
}

function verdict(r, floor) {
    return (r >= floor) ? "pass" : "FAIL"
}

BEGIN {
    OFS = "\t"
    status = 0
    pairs = 0
    print "ratio", "text", "large", "non-text", "fg", "bg", "label"
}

/^[ \t]*$/ || /^[ \t]*;/ { next }

{
    pairs++
    label = ""
    for (n = 3; n <= NF; n++) label = label (n > 3 ? " " : "") $n
    if (NF < 2) {
        print "unchecked", "-", "-", "-", $1, "", label
        status = 2
        next
    }
    if (!parse($1)) {
        print "unchecked", "-", "-", "-", $1, $2, label
        status = 2
        next
    }
    lf = luminance()
    if (!parse($2)) {
        print "unchecked", "-", "-", "-", $1, $2, label
        status = 2
        next
    }
    lb = luminance()
    if (lf >= lb) ratio = (lf + 0.05) / (lb + 0.05)
    else ratio = (lb + 0.05) / (lf + 0.05)
    cut = int(ratio * 100) / 100
    print sprintf("%.2f", cut), verdict(ratio, 4.5), verdict(ratio, 3), verdict(ratio, 3), $1, $2, label
}

END {
    if (pairs == 0) {
        print "nothing checked: no colour pair was read"
        status = 2
    }
    exit status
}
