from cad.eng_drawing import Sheet,eng_drawing
from plate import plate
@eng_drawing(out="plate.pdf")
def drawing():
    sheet=Sheet("A3",title="PLATE",part_number="TEST-01")
    top,front,right=sheet.three_views(plate().shape)
    top.overall()
    return sheet
if __name__=="__main__":
    drawing()
