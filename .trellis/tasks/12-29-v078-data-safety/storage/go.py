import subprocess as p,time,sys,io
from PIL import Image
def adb(*args):
 a=['adb','-s','127.0.0.1:16416',*args]
 b=p.run(a,capture_output=True)
 with open('actions.log','a') as log:print(time.strftime('%H:%M:%S'),a,b.returncode,b.stderr[:128],file=log)
 b.check_returncode()
 return b.stdout
for s in sys.argv[1:]:
 if s.startswith('!'):print(adb('shell',s[1:]).decode(errors='ignore')[:250])
 elif s.isdigit():time.sleep(int(s)/1000)
 elif ',' in s:
  x=s.split(',')
  adb('shell','input','tap' if len(x)==2 else 'swipe',*x)
  time.sleep(.35)
 else:
  time.sleep(.6)
  b=adb('exec-out','screencap','-p');im=Image.open(io.BytesIO(b))
  open(s+'.png','wb').write(b)
  im.thumbnail((600,520));im.save('prev.png')
