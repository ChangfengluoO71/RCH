import os,sys,subprocess,sqlite3,tempfile,json,threading,concurrent.futures
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote
here=Path(__file__).resolve().parent
root=Path(tempfile.mkdtemp(prefix='RCH-071-Sync-'))
files={}
bad=''
barrier=None
manifest='/sync/manifest.json'
logs=open(here/'http.log','w',encoding='utf8')
class Handler(BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def respond(self):
  p=unquote(self.path).rstrip('/')
  m=self.command
  d=self.rfile.read(int(self.headers.get('Content-Length',0)))
  status,out=200,b''
  if m=='GET':
   if p in files:out=files[p]
   else:status=404
  elif m=='PUT':
   if barrier and '/state/' in p:barrier.wait(timeout=8)
   if bad and bad in p:status=503
   else:files[p]=d;status=201
  elif m=='DELETE':files.pop(p,None);status=204
  elif m=='MKCOL':status=201
  elif m=='PROPFIND':
   status=207
   out=('<D:multistatus xmlns:D="DAV:">'+''.join('<D:response><D:href>'+k+'</D:href><D:propstat><D:prop><D:resourcetype/><D:getcontentlength>'+str(len(v))+'</D:getcontentlength></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>' for k,v in files.copy().items() if k.startswith(p+'/'))+'</D:multistatus>').encode()
  print(m,p,status,len(d),len(out),'if-match:',self.headers.get('If-Match'),file=logs,flush=True)
  self.send_response(status);self.send_header('Content-Length',str(len(out)));self.end_headers();self.wfile.write(out)
 do_GET=do_PUT=do_DELETE=do_MKCOL=do_PROPFIND=respond
server=ThreadingHTTPServer(('127.0.0.1',0),Handler)
threading.Thread(target=server.serve_forever,daemon=True).start()
print('temp root',root)
def db(a):return sqlite3.connect(root/a/'appdata/RCH/database.db')
def run(a,op='sync'):
 path=root/a
 (path/'appdata/RCH').mkdir(parents=True,exist_ok=True)
 (path/'audit.marker').touch()
 env=dict(os.environ,APPDATA=str(path/'appdata'),LOCALAPPDATA=str(path/'appdata'),TEMP=str(path),TMP=str(path),NO_PROXY='*')
 r=subprocess.run([here/'actor.exe',str(server.server_port),op],cwd=path,env=env,capture_output=True,encoding='utf8',errors='replace',timeout=20)
 print(a,op,'exit',r.returncode,r.stdout.strip(),r.stderr.strip())
 if r.returncode not in (0,1):raise RuntimeError(r.returncode)
 with db(a) as c:print(a,'metas',c.execute('select title,updated_at,deleted from book_metas order by title').fetchall(),'history',c.execute('select count(*) from sync_history').fetchone())
 return r.returncode
def title(a,t,clock):
 with db(a) as c:assert c.execute('update book_metas set title=?,updated_at=?',(t,clock)).rowcount==1
def revision():return json.loads(files[manifest])['revision']
def meta():
 f=json.loads(files[manifest])['files']
 return '/sync/'+next(v for k,v in f.items() if 'meta' in k)
print('seed and pull')
assert run('A','seed')==0
assert run('B')==0
print('manifest',json.loads(files[manifest])['files'])
print('edit on B and pull on A')
title('B','B2',200)
run('B');run('A')
print('manifest upload fail + retry')
title('A','A3',300)
bad=manifest;old=revision()
assert run('A')==1 and old==revision()
bad='';run('A');run('B')
print('empty referenced payload')
k=meta();v=files[k];files[k]=b''
assert run('B')==1
files[k]=v;run('B')
print('post-commit device upload fail + retry')
title('A','A4',400)
bad='/devices/';old=revision()
assert run('A')==1
print('server revision',old,revision())
bad='';run('A');run('B')
print('integrity')
for a in 'AB':
 with db(a) as c:print(a,c.execute('pragma integrity_check').fetchone())
print('parallel writes to distinct books')
for a in 'AB':
 with db(a) as c:
  key=c.execute('select key from book_metas').fetchone()[0]
  key=key.rsplit('/',1)[0]+'/'+a+'-only.cbz'
  c.execute("INSERT INTO book_metas (key,title,rotations,updated_at,deleted) VALUES (?,?,'{}',500,0)",(key,a+'-only'))
barrier=threading.Barrier(2)
with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
 print('parallel exits',list(pool.map(run,'AB')))
barrier=None
print('remote revision after race',revision(),'remote A-only',b'A-only' in files[meta()],'remote B-only',b'B-only' in files[meta()])
print('clean third client')
run('C')
print('resync A,B,C')
for a in 'ABC':run(a)
logs.close()
