from pathlib import Path
exec(Path('records.py').read_text(encoding='utf-8').replace('logs.close()',''))
def pages(a):
 with db(a) as c:return c.execute('select title,last_page from read_records order by title').fetchall()
for a in 'AB':
 assert pages(a)==[('a',3),('b',19)],pages(a)
assert run('C')==0
assert pages('C')==pages('A')
before=revision()
for a in 'ABCA':
 assert run(a)==0
 assert pages(a)==[('a',3),('b',19)]
print('stable rev',before,revision())
assert revision()==before
with db('B') as c:
 k=c.execute("select key from read_records where title='a'").fetchone()[0]
 c.execute('delete from read_records where key=?',(k,))
 c.execute("insert into sync_tombstones(entity,key,updated_at) values('records',?,3000)",(k,))
for a in 'BACB':
 assert run(a)==0
 assert pages(a)==[('b',19)], pages(a)
print('explicit tombstone propagated',revision())
url='/sync/'+json.loads(files[manifest])['files']['records']
files[url]=next(x for x in files[url].splitlines() if json.loads(x)['deleted'])+b'\n'
before=revision()
assert run('A')==1
assert revision()==before and pages('A')==[('b',19)]
print('partial remote blocked; local intact')
logs.close()
