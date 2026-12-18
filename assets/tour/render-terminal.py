"""Render the README tour from the actual scenes. Requires Pillow and DejaVu Sans Mono."""
from pathlib import Path
import json
import re
import subprocess
from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).resolve().parent
dots = ((1, 2, 4, 64), (8, 16, 32, 128))
font = ImageFont.truetype("DejaVuSansMono.ttf", 15)
title = ImageFont.truetype("DejaVuSansMono-Bold.ttf", 17)
palette = dict(zip([60, 67, 75, 80, 122, 183, 222, 231], ["#314567", "#567ca0", "#719dd8", "#56c8f4",
                                    "#6af7ce", "#b6a2ff", "#ffbf75", "#f3f8ff"]))
palette.update({24: "#225979", 130: "#ca773e", 94: "#95502e", 114: "#82cf74",
                208: "#ff8923", 230: "#fff0c7", 211: "#ff92ad"})
bg = "#091222"
width, height = 1080, 624


def render(scene, lines):
    image = Image.new("RGB", (width, height), bg)
    pen = ImageDraw.Draw(image)
    pen.rectangle((0, 0, width, 51), fill="#11213a")
    pen.text((24, 16), "STRATUM", font=title, fill="#6af7ce")
    for i, name in enumerate(("federation", "voice", "terrain")):
        x = 210 + i*201
        active = name == scene
        pen.text((x, 16), f"{i+1}  {name.title()}", font=title,
                 fill="#f3f8ff" if active else "#8196b6")
        if active:
            pen.rectangle((x, 48, x+157, 51), fill="#6af7ce")
    pen.text((910, 17), "DEMO  /  UTF-8", font=font, fill="#8196b6")
    for j, row in enumerate(lines):
        x, y = 36, 73 + j*18
        for token in re.split(r"(\x1b\[[0-9;]+[mG])", row):
            if token.startswith("\x1b"):
                if token.endswith("G"):
                    x = 36 + 9*(int(token[2:-1])-1)
                else:
                    color = palette[int(token[2:-1].split(";")[-1])]
                continue
            for char in token:
                if 0x2800 <= ord(char) < 0x2900:
                    for dx, column in enumerate(dots):
                        for dy, mask in enumerate(column):
                            if mask & ord(char):
                                a, b = x+dx*4.5, y+dy*4.5
                                pen.ellipse((a, b, a+2.6, b+2.6), fill=color)
                elif char != " ":
                    pen.text((x,y), char, font=font, fill=color)
                x += 9
    return image.quantize(48, method=Image.Quantize.FASTOCTREE)


if __name__ == "__main__":
    data = subprocess.check_output(
        ["cargo", "run", "--locked", "--quiet", "-p", "stratum-animate", "--example", "tour"],
        cwd=HERE.parents[1], text=True)
    frames = [render(*json.loads(line)) for line in data.splitlines()]
    frames[0].save(HERE/"terminal.gif", save_all=True, append_images=frames[1:],
                   loop=0, duration=120, optimize=True, disposal=1)
