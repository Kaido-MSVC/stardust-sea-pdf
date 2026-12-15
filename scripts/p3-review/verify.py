"""獨立讀回原型 DOCX、關聯、尺寸及代表像素。"""
from pathlib import Path
from io import BytesIO
from zipfile import ZipFile, ZIP_DEFLATED
from xml.etree import ElementTree
import sys
from PIL import Image

with ZipFile(Path(sys.argv[1])) as archive:
    assert archive.testzip() is None
    assert len(archive.infolist()) == 5
    assert all(entry.compress_type == ZIP_DEFLATED for entry in archive.infolist())
    parts = {key: ElementTree.fromstring(archive.read(key))
             for key in archive.namelist() if not key.endswith(".png")}
    assert any(item.get("ContentType") == "image/png"
               for item in parts["[Content_Types].xml"])
    document = parts["_rels/.rels"][0].attrib["Target"]
    drawing = parts[document].find(".//{*}drawing")
    assert drawing.find(".//{*}extent").attrib == {"cx": "812800", "cy": "812800"}
    embed = next(iter(drawing.find(".//{*}blip").attrib.values()))
    relation = parts["word/_rels/document.xml.rels"][0].attrib
    assert relation["Id"] == embed and relation["Type"].endswith("/image")
    data = archive.read("word/" + relation["Target"])
    with Image.open(BytesIO(data)) as image:
        assert image.mode == "RGBA" and image.size == (128, 128)
        assert image.getpixel((10, 5)) == (0, 0, 0, 0)
        assert image.getpixel((60, 30)) == (199, 100, 50, 128)
        assert image.getpixel((32, 74))[3] == 255
    print("PASS DOCX CRC, Deflate, XML, relationship, extent, RGBA")
