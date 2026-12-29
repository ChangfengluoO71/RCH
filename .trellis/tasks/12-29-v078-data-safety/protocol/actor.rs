use rust_lib_app::{db,sync,source::webdav::WebDavClient};
fn main(){
 let args:Vec<_>=std::env::args().collect();
 let port:u16=args[1].parse().unwrap();
 let root=std::env::current_dir().unwrap().join("appdata");
 assert_eq!(std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap()),root);
 assert!(std::env::current_dir().unwrap().join("audit.marker").is_file());
 assert_eq!(rust_lib_app::cache::cache_root(),root.join("RCH"));
 let fp=db::compute_source_fingerprint("webdav",Some("http://127.0.0.1:1"),"/books",None);
 if args[2]=="seed" {
 let c=db::get().lock().unwrap();
 c.execute("INSERT INTO book_sources (id,type,name,path,url,fingerprint,updated_at,deleted) VALUES ('s1','webdav','NAS','/books','http://127.0.0.1:1',?1,1000,0)",[fp]).unwrap();
 c.execute("INSERT INTO book_metas (key,title,rotations,updated_at,deleted) VALUES ('webdav|s1|/books/a.cbz','Seed','{}',100,0)",[]).unwrap();
 }
 let (client,_)=WebDavClient::new(&format!("http://127.0.0.1:{port}/"),"fake","fake").unwrap();
 match sync::sync_with_webdav_global(&client,"sync","windows"){
 Ok(o)=>println!("OK rev={} retries={} changes={:?}",o.revision,o.conflict_retries,o.changed_entities),
 Err(e)=>{println!("ERR {e:#}");std::process::exit(1)}
 }
}
