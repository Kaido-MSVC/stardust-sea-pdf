from pathlib import Path
import struct,zipfile,hashlib,sys,xml.etree.ElementTree as ET
def inspect(path,method):
 b=path.read_bytes()
 with zipfile.ZipFile(path) as z:
  assert len(z.infolist())==len(set(z.namelist()))==5 and z.testzip() is None
  result={}
  for i in z.infolist():
   h=i.header_offset
   sig,v,f,m,t,d,c,s,u,n,x=struct.unpack_from('<4s5H3I2H',b,h)
   assert sig==b'PK\x03\x04' and f==i.flag_bits and f&9==8 and m==i.compress_type==method
   assert (c,s,u)==(0,0,0) and b[h+30:h+30+n].decode()==i.filename
   p=h+30+n+x+i.compress_size
   dd=struct.unpack_from('<3I',b,p+4 if b[p:p+4]==b'PK\x07\x08' else p)
   assert dd==(i.CRC,i.compress_size,i.file_size)
   data=z.read(i)
   xml=ET.fromstring(data)
   if i.filename.endswith('.rels'):
    for rel in xml:
     assert ('word/' if i.filename.startswith('word/') else '')+rel.attrib['Target'] in z.namelist()
   result[i.filename]=hashlib.sha256(data).hexdigest()
   print(path.name,i.filename,f,m,c,s,u,dd,result[i.filename])
  return result
old=list(Path('target').glob('p2-candidate-*/*.docx'))
assert len(old)==6
other=Path(sys.argv[1]) if len(sys.argv)>1 else next(Path('target').glob('p2-docx-*/diagnostic-deflate-*'))
for file in old:
 assert inspect(file,0)==inspect(other/file.name,8)
print('6/6 identical')
