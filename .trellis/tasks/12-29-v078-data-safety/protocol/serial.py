from pathlib import Path
exec(Path('probe.py').read_text(encoding='utf-8').split("print('seed and pull')")[0].replace("'http.log'","'serial-http.log'"))
def check():
 print('revision',revision(),'active payload',meta())
 for line in files[meta()].splitlines():
  print('remote',json.loads(line))
assert run('A','seed')==0
assert run('B')==0
check()
print('B adds second book only')
with db('B') as c:
 key=c.execute('select key from book_metas').fetchone()[0].rsplit('/',1)[0]+'/b.cbz'
 c.execute("INSERT INTO book_metas (key,title,rotations,updated_at,deleted) VALUES (?,?,'{}',500,0)",(key,'Second'))
assert run('B')==0
check()
print('A pulls')
assert run('A')==0
check()
print('B pulls again')
assert run('B')==0
check()
for a in 'AB':
 with db(a) as c:print(a,c.execute('pragma integrity_check').fetchone())
logs.close()
