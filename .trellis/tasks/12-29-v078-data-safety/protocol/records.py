from pathlib import Path
exec(Path('probe.py').read_text(encoding='utf-8').split("print('seed and pull')")[0].replace("'http.log'","'records-http.log'"))
def dump():
 filesmap=json.loads(files[manifest])['files']
 print('revision',revision(),'files',filesmap)
 if 'records' in filesmap:
  for l in files['/sync/'+filesmap['records']].splitlines():print('record',json.loads(l))
 for a in 'AB':
  with db(a) as c:print(a,c.execute('select path,last_page,read_count,deleted from read_records order by path').fetchall())
assert run('A','seed')==0
assert run('B')==0
with db('A') as c:
 for book,num in [('a',3),('b',7)]:
  path='/books/'+book+'.cbz'
  c.execute("INSERT INTO read_records (key,source_id,source_type,path,title,last_page,read_count,last_read_at,updated_at,deleted) VALUES (?,'s1','webdav',?,?,?,1,1000,1000,0)",('webdav|s1|'+path,path,book,num))
assert run('A')==0
assert run('B')==0
dump()
with db('B') as c:
 assert c.execute("update read_records set last_page=19,read_count=2,last_read_at=2000,updated_at=2000 where path='/books/b.cbz'").rowcount==1
for a in 'BAB':
 assert run(a)==0
 dump()
logs.close()
