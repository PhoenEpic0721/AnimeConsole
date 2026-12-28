"""Recreate the local development icon with Pillow. Not a desktop dependency."""
from PIL import Image,ImageDraw
from pathlib import Path
p=Path(__file__).resolve().parent/'icons'
p.mkdir(exist_ok=True)
im=Image.new('RGBA',(256,256))
d=ImageDraw.Draw(im)
d.rounded_rectangle((4,4,252,252),60,fill='#103D47')
d.ellipse((82,44,174,136),fill='#ffbb76')
for y,c in [(112,'#6ae3d3'),(159,'#f5faff')]:
    import math
    pts=[(x, y+int(17*math.sin((x-84)/30))) for x in range(39,218)]
    d.line(pts,fill=c,width=20)
    for x,yy in [pts[0],pts[-1]]:d.ellipse((x-10,yy-10,x+10,yy+10),fill=c)
im.save(p/'icon.ico',sizes=[(n,n) for n in (16,24,32,48,64,128,256)])
