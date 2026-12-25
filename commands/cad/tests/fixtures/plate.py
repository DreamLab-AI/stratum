import build123d as bd
from cad import model
from pathlib import Path

@model
def plate():
    part = bd.Box(40,20,6)-bd.Cylinder(4,6)
    part.label="plate"
    return part

if __name__=="__main__":
    doc=plate()
    for name in ["plate.step","scene.glb","plate.stl"]:
        doc.export(Path(__file__).with_name(name))
