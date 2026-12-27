'''Run production guard decisions with isolated Binder, journal and kernel fixtures.'''
import pathlib
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
JAVA = ROOT / 'dex/app/src/main/java/com/xayah/dex'
GUARD = ROOT / 'rust/src/guard'


def source(name):
    return (GUARD / (name + '.rs')).read_text(encoding='utf8')


def run_host(code):
    with tempfile.TemporaryDirectory() as tmp:
        exe = pathlib.Path(tmp) / 'guard.exe'
        subprocess.run(['rustc', '--edition=2021', '--test', '-A', 'dead_code', '-A', 'unused_imports',
                        '-', '-o', exe], input=code.encode(), check=True)
        subprocess.run([exe, '--test-threads=1'], check=True, cwd=tmp, timeout=20)


def run_observer(name, code):
    with tempfile.TemporaryDirectory() as tmp:
        policy = (JAVA / 'StopPolicy.java').read_text(encoding='utf-8')
        (pathlib.Path(tmp) / 'StopPolicy.java').write_text(
            policy.removeprefix('package com.xayah.dex;'), encoding='utf-8')
        fixture = pathlib.Path(tmp) / (name + '.java')
        fixture.write_text(code, encoding='utf-8')
        subprocess.run(['javac', '-encoding', 'UTF-8', fixture.name], cwd=tmp, check=True)
        subprocess.run(['java', name], cwd=tmp, check=True, timeout=15)


def section(text, start, end):
    begin = text.find(start)
    if begin < 0:
        raise AssertionError(f"Missing Rust fixture start {start!r}")
    finish = text.find(end, begin + len(start))
    if finish < 0:
        raise AssertionError(f"Missing Rust fixture end {end!r} after {start!r}")
    return text[begin:finish]


def rename_owner():
    return section(source('coord_refresh'), '#[derive(Clone, Copy)]\npub(super) struct RenameOwner',
                   '#[allow(clippy::too_many_arguments)]')


def common(events=False):
    src = source('coordinator')
    return ('' if events else 'mod events {#[derive(Default,Debug)]pub struct Observer;pub fn postflight_owns_lock(_: &super::Session){}}\n') + r'''
use std::{io::{self,Read,Write},fmt::Write as _,time::{Instant,Duration},fs,
    path::{Path,PathBuf},collections::{BTreeMap,BTreeSet},sync::{Mutex,MutexGuard,OnceLock}};
// Session carries an opaque reference to the Android-only inotify watcher.
mod v1_watch { #[derive(Debug)] pub struct Watch; }
fn proc_birth(pid:i32)->i64{assert_eq!(pid,7);42}
''' + section(src, 'type Out', 'fn proc_birth(') + section(src, 'fn audio(', 'fn mark(') + r'''
static WARNINGS:Mutex<usize>=Mutex::new(0);
fn mark(_:i32,_:&str,reason:&str,warn:bool)->Option<String>{
    if warn{assert_eq!(reason,"observer-refresh-pending");*WARNINGS.lock().unwrap()+=1;} None
}
''' + section(src[src.index('fn mark('):], 'impl State', 'fn end_scope(')


def module(name):
    return f'#[path="{(GUARD / ("coord_" + name + ".rs")).as_posix()}"] mod {name};\n'


class GuardReleaseBehaviorTest(unittest.TestCase):
    def test_stable_parent_rechecks_leaf_names_and_inodes_without_stat(self):
        scope = (GUARD.parent / 'storage/backup_uid_scope.rs').read_text(encoding='utf8')
        view = section(scope, '#[derive(Clone, Copy)]\nenum GroupView {', 'fn check_group_view(')
        run_host(r'''
use std::{io, ffi::OsString, path::Path};
type Layout = Vec<(OsString, u64)>;
fn rows() -> Layout {
    vec![("".into(),0), ("pid_12".into(),42), ("pid_8".into(),63)]
}
fn group_dirs(group: &Path) -> io::Result<Option<Layout>> {
    let mut after = rows();
    match group.to_str().unwrap() {
        "added" => after.push(("pid_9".into(),81)),
        "removed" => { after.pop(); },
        "replaced" => after[1].1 += 1,
        "duplicate" => after[1].0 = "pid_8".into(),
        "zero" => after[1].1 = 0,
        "unknown" => return Ok(None),
        "denied" => return Err(io::ErrorKind::PermissionDenied.into()),
        "reordered" => after.swap(1,2),
        _ => (),
    }
    Ok(Some(after))
}
fn flat_device(group: &Path, dirs: &[(OsString,u64)]) -> Option<u64> {
    let unique: std::collections::HashSet<_> = dirs.iter().map(|(name, _)| name).collect();
    if unique.len() != dirs.len() { return None; }
    match group.to_str().unwrap() {
        "different_device" => Some(9),
        "no_stat" => None,
        _ => Some(7),
    }
}
''' + view + r'''
#[test]
fn stable_layout_needs_positive_evidence() {
    let v = GroupView::StableParent;
    for flat in [None, Some(7)] {
        for name in ["added","removed","replaced","unknown"] {
            assert!(!v.matches_after(Path::new(name), &mut rows(), flat).unwrap());
        }
        assert!(v.matches_after(Path::new("reordered"), &mut rows(), flat).unwrap());
        assert!(v.matches_after(Path::new("denied"), &mut rows(), flat).is_err());
    }
    for name in ["duplicate","zero"] {
        let path = Path::new(name);
        let mut same = group_dirs(path).unwrap().unwrap();
        assert!(!v.matches_after(path, &mut same, None).unwrap());
    }
    let duplicate = Path::new("duplicate");
    let mut repeated = group_dirs(duplicate).unwrap().unwrap();
    assert!(!v.matches_after(duplicate, &mut repeated, Some(7)).unwrap());
    assert!(v.matches_after(Path::new("no_stat"), &mut rows(), None).unwrap());
    for name in ["different_device","no_stat"] {
        assert!(!v.matches_after(Path::new(name), &mut rows(), Some(7)).unwrap());
    }
}
#[test]
fn inventory_keeps_existing_turnover_rules() {
    for allow_empty in [false, true] {
        let inventory = GroupView::Inventory { allow_empty };
        assert!(inventory.matches_after(Path::new("denied"), &mut rows(), None).unwrap());
        assert!(inventory.matches_after(Path::new("denied"), &mut rows(), Some(7)).is_err());
        assert!(!inventory.matches_after(Path::new("removed"), &mut rows(), Some(7)).unwrap());
    }
}
''')

    def test_v2_removed_leaf_requires_confirmed_absence_and_same_parent(self):
        scope = (GUARD.parent / 'storage/backup_uid_scope.rs').read_text(encoding='utf8')
        proof = section(scope, 'fn group_identity(', 'fn group_dirs(')
        # Windows lacks unix::ffi and MetadataExt. The fake file system
        # supplies the raw kernel errors and each metadata observation.
        proof = proof.replace('use std::os::unix::ffi::OsStrExt;', '')
        proof = proof.replace('name.as_bytes()', 'name.as_encoded_bytes()')
        run_host(r'''
use std::{io, path::Path, ffi::OsStr, cell::RefCell};
mod libc { pub const ENOENT:i32=2; pub const ENODEV:i32=19; }
struct Meta(u64,u64,bool);
impl Meta {
    fn dev(&self)->u64{self.0}
    fn ino(&self)->u64{self.1}
    fn is_dir(&self)->bool{self.2}
}
thread_local!{static QUEUE:RefCell<Vec<(bool,Result<Meta,i32>)>>=RefCell::default();}
mod fs {
    use super::*;
    pub(super) fn symlink_metadata(p:impl AsRef<Path>)->io::Result<Meta>{
        let (root,result)=QUEUE.with_borrow_mut(|q|q.remove(0));
        assert_eq!(p.as_ref()==Path::new("group"),root);
        result.map_err(io::Error::from_raw_os_error)
    }
}
fn invalid()->io::Error{io::ErrorKind::InvalidData.into()}
fn guard_profile(_:std::fmt::Arguments<'_>){}
''' + section(scope,'fn pid_leaf_name(', '#[test]') + proof + r'''
#[test]
fn unplug_is_not_proof_of_departure(){
    let test=|name:&str,errno,seq|{
        QUEUE.with_borrow_mut(|q|*q=seq);
        let gone=lost_pid_leaf(Path::new("group"),(8,19),OsStr::new(name),
                               &io::Error::from_raw_os_error(errno));
        assert!(QUEUE.with_borrow(|q|q.is_empty()));
        gone
    };
    for errno in [2,19] {
        let missing=|| (false,Err(2));
        let same=|| (true,Ok(Meta(8,19,true)));
        assert!(test("pid_45",errno,vec![missing(),same(),missing()]));
        for invalid in ["","..","pid_45/x","cgroup.procs","pid_"] {
            assert!(!test(invalid,errno,vec![]));
        }
        for parent in [Err(2),Err(13),Ok(Meta(9,19,true)),Ok(Meta(8,20,true)),
                       Ok(Meta(8,0,true)),Ok(Meta(8,19,false))] {
            assert!(!test("pid_45",errno,vec![missing(),(true,parent)]));
        }
        for pos in [0,1] {
            for live in [Ok(Meta(8,31,true)),Ok(Meta(8,32,false)),Err(5),Err(13),Err(19)] {
                let mut reads=if pos==0{vec![]}else{vec![missing(),same()]};
                reads.push((false,live));
                assert!(!test("pid_45",errno,reads));
            }
        }
    }
    for errno in [1,3,5,13,20] {assert!(!test("pid_45",errno,vec![]));}
}
''')

    def test_parked_publication_hint_never_grants_ownership(self):
        scope = (GUARD.parent / 'storage/backup_uid_scope.rs').read_text(encoding='utf8')
        cfg = '#[cfg(all(target_os = "android", target_arch = "aarch64"))]'
        run_host(r'''
use std::{cell::RefCell,collections::HashMap,time::Instant};
#[derive(Clone)]struct KillTarget {pid:i32,uid:i32,start_time:u64,process:String}
#[derive(Clone)]struct Lease {uid:i32,user:i32,pkg:String,layout:u8,token:i32}
#[derive(Clone)]struct Hold {lease:Lease}
#[derive(Clone)]struct Wait {pid:i32,birth:u64,death:Option<bool>,parked:Option<Hold>,yielded:Instant}
#[derive(Clone,Default)]struct Scope {
    user:i32, uid:i32, token:i32, pkg:String, backup_only:bool, exclusive:bool, opaque:bool,
    opaque_stop:bool, respawn_guard:bool, role_writer:bool, promoted_writer:bool,
    attempts:Vec<()>, write_worker:Option<()>, write_attempt:Option<()>, quiet_nonce:Option<()>,
    hold:Option<Hold>, restart_recheck:Option<Wait>, v1_window:Option<()>, renew_layout:Option<u8>,
    pending_pids:HashMap<i32,u64>, leaves:Vec<KillTarget>
}
#[derive(Default)]struct Ledger {active:Vec<Scope>}
thread_local!{static SCOPES:RefCell<Ledger>=RefCell::default();}
fn app_uid(user:i32,uid:i32)->bool {user==0 && uid==10023}
fn pidfd_exited(d:&bool,_:u8)->Result<bool,()> {Ok(*d)}
fn install(s:Scope){SCOPES.with_borrow_mut(|p| p.active=vec![s]);}
''' + section(scope, 'fn idle_backup_publication(', cfg)
            + section(scope, 'pub(crate) fn parked_publication_hint(', cfg)
            + section(scope, 'pub(crate) fn backup_publication_owner(', '// The UID scan can reach')
            + r'''
#[test]
fn only_exact_live_idle_child_gets_a_timestamp() {
    let mut t=KillTarget{pid:101,uid:10023,start_time:77,process:"org.example".into()};
    let lease=Lease{user:0,uid:t.uid,pkg:t.process.clone(),token:8,layout:3};
    let at=Instant::now();
    let base=Scope{uid:t.uid,pkg:t.process.clone(),token:8,backup_only:true,exclusive:true,
        renew_layout:Some(3),restart_recheck:Some(Wait{pid:t.pid,birth:t.start_time,death:Some(false),
            yielded:at,parked:Some(Hold{lease})}),..Scope::default()};
    install(base.clone());
    assert_eq!(parked_publication_hint(&t),Some(at));
    assert_eq!(backup_publication_owner(&t),None);
    for i in 0..30 {
        let mut s=base.clone();
        let w=s.restart_recheck.as_mut().unwrap();
        let l=&mut w.parked.as_mut().unwrap().lease;
        match i {
            0=>s.uid+=1,1=>s.user+=1,2=>s.token=0,3=>s.backup_only=false,4=>s.exclusive=false,
            5=>s.respawn_guard=true,6=>s.opaque=true,7=>s.opaque_stop=true,8=>s.role_writer=true,
            9=>s.promoted_writer=true,10=>s.write_worker=Some(()),11=>s.write_attempt=Some(()),
            12=>s.attempts.push(()),13=>s.quiet_nonce=Some(()),14=>s.hold=w.parked.clone(),
            15=>s.v1_window=Some(()),16=>s.leaves.push(t.clone()),17=>{s.pending_pids.insert(t.pid,78);},
            18=>s.renew_layout=None,19=>s.pkg.push_str(":worker"),20=>w.pid+=1,21=>w.birth+=1,
            22=>w.death=None,23=>w.death=Some(true),24=>l.token+=1,25=>l.uid+=1,26=>l.user+=1,
            27=>l.pkg.push_str(":s"),28=>l.layout=1,29=>w.parked=None,_=>unreachable!()
        }
        install(s);
        assert!(parked_publication_hint(&t).is_none(),"case {i}");
        assert!(backup_publication_owner(&t).is_none(),"case {i}");
    }
    install(base.clone());
    SCOPES.with_borrow_mut(|p|p.active.push(base.clone()));
    assert!(parked_publication_hint(&t).is_none());
    let mut system=base.clone();
    system.uid=1000;
    system.restart_recheck.as_mut().unwrap().parked.as_mut().unwrap().lease.uid=1000;
    install(system);
    assert!(parked_publication_hint(&KillTarget{uid:1000,..t.clone()}).is_none());
    install(Scope{restart_recheck:None,renew_layout:None,..base});
    assert!(parked_publication_hint(&t).is_none());
    assert_eq!(backup_publication_owner(&t),Some(8));
    t.process.push_str(":worker");
    assert_eq!(backup_publication_owner(&t),Some(8));
    t.process.push_str(":sibling");
    assert_eq!(backup_publication_owner(&t),None);
}
''')

    def test_proc_readers_publication_and_departure(self):
        binary = (GUARD.parent / 'bin/cgfreezer.rs').read_text(encoding='utf8')
        scan = source('proc_scan')
        run_host(r'''
use std::{fs,io,path::Path,time::Duration,sync::atomic::{AtomicUsize,Ordering}};
mod libc {
    pub const ENOENT:i32=2;
    pub const ESRCH:i32=3;
    pub const EPERM:i32=1;
    pub const EACCES:i32=13;
    pub const EIO:i32=5;
}
fn guard_profile(_: std::fmt::Arguments<'_>) {}
''' + section(binary, 'fn read_proc_bounded', '#[test]')
            + section(binary, '#[derive(Default)]\nstruct EntryGate {', 'fn freeze_pid_with_reader(')
            + section(binary, 'fn fresh_v1_main(', '#[cfg(all(target_os = "android", target_arch = "aarch64"))]')
            + section(binary, 'fn observe_publication_until(', '#[cfg(all(target_os = "android", target_arch = "aarch64"))]')
            + section(binary, 'fn observe_v1_publication(', 'fn refresh_exit_candidate(')
            + section(binary, 'fn transitioning_leaf_gone(', 'fn wait_v1_retirement(')
            + section(binary, 'fn empty_v1_after_exit(', 'fn discovery_departed(')
            + r'''
// Advance a logical clock in the fixture. The production 6 ms admission
// window must not depend on the host test runner getting a time slice.
#[derive(Clone,Copy,PartialEq,Eq,PartialOrd,Ord)]
struct Instant(Duration);
static TICKS:AtomicUsize=AtomicUsize::new(0);
impl Instant {
    fn now()->Self { Self(Duration::from_micros(TICKS.fetch_add(100,Ordering::Relaxed) as u64)) }
    fn elapsed(self)->Duration { Self::now().0.saturating_sub(self.0) }
    fn saturating_duration_since(self,start:Self)->Duration { self.0.saturating_sub(start.0) }
}
impl std::ops::Add<Duration> for Instant {
    type Output=Self;
    fn add(self,delta:Duration)->Self { Self(self.0+delta) }
}
struct KillTarget {pid:i32, uid:i32, start_time:u64, process:String}
static MODE:AtomicUsize=AtomicUsize::new(0);
static READS:AtomicUsize=AtomicUsize::new(0);
fn freeze_peer_closed()->bool {MODE.load(Ordering::Relaxed)==1}
mod cgroup_lease { pub fn blocked()->bool {super::MODE.load(super::Ordering::Relaxed)==2} }
fn read_proc_start_time(_:i32)->Option<u64> {
    Some(if MODE.load(Ordering::Relaxed)==3 {99} else {88})
}
fn parse_status_uid_c(_:i32)->i32 {
    if MODE.load(Ordering::Relaxed)==4 {-1} else {10023}
}
fn read_cmdline_c(_:i32,_:usize)->Option<String> {
    READS.fetch_add(1,Ordering::Relaxed);
    match MODE.load(Ordering::Relaxed) {
        5=>Some("<pre-initialized>".to_owned()),
        6=>None,
        _=>Some("org.example".to_owned()),
    }
}
#[test]
fn parked_window_respects_all_deadlines() {
    let at=|ms|Instant(Duration::from_millis(ms));
    for (start,parked,until,end) in [(5,0,100,7),(31,0,100,32),(55,0,100,32),
                                      (7,3,8,8),(7,3,6,6),(110,100,200,112),(2,10,100,4)] {
        assert!(parked_observation_end(at(start),at(parked),at(until))==at(end));
    }
}
#[test]
fn v1_observation_stops_on_invalid_identity_or_deadline() {
    let target=KillTarget {pid:123,uid:10023,start_time:88,process:"org.example".to_owned()};
    observe_v1_publication(&target,Instant::now(),false);
    assert_eq!(READS.load(Ordering::Relaxed),0);
    for mode in 1..=6 {
        MODE.store(mode,Ordering::Relaxed);
        READS.store(0,Ordering::Relaxed);
        observe_v1_publication(&target,Instant::now()+Duration::from_secs(1),true);
        // Placeholder or missing argv must immediately end the hint.
        assert_eq!(READS.load(Ordering::Relaxed),usize::from(mode>=5));
    }
}
#[test]
fn managed_and_unowned_departures_need_independent_absence() {
    let leaf=Path::new("cg/uid_10023/pid_123");
    let proc=Path::new("proc/123");
    let procs=Path::new("v1/speedbackup_frozen_123/cgroup.procs");
    fs::create_dir_all(leaf).unwrap();
    fs::create_dir_all(proc).unwrap();
    fs::create_dir_all(procs.parent().unwrap()).unwrap();
    fs::write(procs,"").unwrap();
    let absent=|| transitioning_leaf_gone(123,10023,leaf,proc);
    let empty=|| empty_v1_after_exit(123,procs,proc);
    let known=EntryGate{identity_refused:true,..EntryGate::default()};
    assert!(known.can_check_v2_exit(64));
    assert!(!known.can_check_v2_exit(16));
    assert!(!EntryGate::default().can_check_v2_exit(64));
    assert!(!EntryGate{placeholder:true,..known}.can_check_v2_exit(64));
    assert!(!EntryGate{pre_attach_retry:true,..known}.can_check_v2_exit(64));
    assert!(!absent() && !empty());
    fs::remove_dir(leaf).unwrap();
    assert!(!absent() && !empty());
    fs::remove_dir(proc).unwrap();
    assert!(probe_v2_departure(('1','1'),false) && absent());
    assert!(!probe_v2_departure(('1','1'),true));
    assert!(!transitioning_leaf_gone(123,10024,leaf,proc));
    assert!(known.can_check_managed_exit(64) && empty());
    assert!(!EntryGate::default().can_check_managed_exit(64));
    assert!(!known.can_check_managed_exit(15));
    assert!(!empty_v1_after_exit(124,procs,proc));
    fs::create_dir(leaf).unwrap();
    assert!(!absent());
    fs::write(procs,"123\n").unwrap();
    assert!(!empty());
    fs::remove_file(procs).unwrap();
    assert!(!empty());
}
mod scan {
    use super::*;
''' + f'    #[path = "{(GUARD / "proc_pool.rs").as_posix()}"] mod pool;\n'
            + section(scan, '#[derive(Copy, Clone)]', '// A best-effort')
            + section(scan, 'fn parse(name:', '#[path = "proc_pool.rs"]')
            + section(scan, 'pub(super) fn indexed<', 'impl Scan {')
            + section(scan, 'fn package_cmdline(', '    #[test]\n    fn proc_scan_matches_self')
            + r'''
}
#[test]
fn complete_stream_and_indexed_tree_even_on_partial_batches() {
    use std::sync::Arc;
    pool::warm();
    // The whole joined result is invalid if a single possible match
    // cannot be read to EOF, including after a valid sibling row.
    let scan_names=|tail:u64| pool::stream(|push|{
        push(0u64);push(tail);Ok(())
    }, |n| {
        use std::io::Read;
        package_cmdline((&b"org.example"[..]).chain(io::repeat(0).take(n)), "org.example")
    }).unwrap();
    assert_eq!(scan_names(500).unwrap().2.len(),2);
    assert!(scan_names(501).is_err());
    assert!(scan_names(999).is_err());
    assert_eq!(scan_names(0).unwrap().2.len(),2);
    for n in (0..=130).chain([255,256,1023,1024,1025]) {
        let seen=Arc::new((0..n).map(|_|AtomicUsize::new(0)).collect::<Vec<_>>());
        let worker=seen.clone();
        let (count,_,stream)=pool::stream(|push|{
            for i in 0..n {push(i);}
            Ok(())
        },move|i|{
            assert_eq!(worker[i].fetch_add(1,Ordering::Relaxed),0);
            Ok(Some(i))
        }).unwrap().unwrap();
        assert_eq!(count,n);
        assert_eq!(stream,(0..n).collect::<Vec<_>>());
        let work=seen.clone();
        let tree=indexed(n,2,move|i|{
            assert_eq!(work[i].fetch_add(1,Ordering::Relaxed),1);
            Ok(Some(i))
        }).unwrap().unwrap();
        assert_eq!(stream,tree);
        if n>0 {
            assert!(indexed(n,2,move|i| if i==n-1 {Err(bad())} else {Ok(Some(i))}).is_err());
            assert!(pool::stream(|push|{for i in 0..n {push(i);}Ok(())},
                move |i| if i==n-1 {Err(bad())} else {Ok(Some(i))}).unwrap().is_err());
        }
    }
    assert!(pool::stream(|push|{push(1);Err(bad())},|i|Ok(Some(i))).unwrap().is_err());
}
}
''')

    def test_payload_stop_retires_only_accepted_same_owner_and_rechecks_exit(self):
        guard = source('guard_orchestrator')
        self.assertIn('app.stop_if_live(id, owner.j, &token, StopBoundary::PayloadEnd)',
                      section(guard, 'pub(super) fn payload_stop(', 'pub(super) fn finalize('))
        self.assertIn('StopBoundary::LegacyImeRetry', section(guard, 'pub(super) fn writer_policy(',
                                                              'pub(super) fn clear_policy('))
        run_host(r'''
use std::{cell::{Cell,RefCell},io,path::Path};
type Result<T=()> = io::Result<T>;
fn invalid()->io::Error{io::Error::from(io::ErrorKind::InvalidData)}
const CG:&str="scope.tokens";
thread_local!{
    static MODE:Cell<&'static str>=Cell::new("");
    static CALLS:RefCell<Vec<&'static str>>=RefCell::new(Vec::new());
}
fn mode()->&'static str{MODE.with(|m|m.get())}
fn note(s:&'static str){CALLS.with_borrow_mut(|v|v.push(s))}
fn called(s:&str)->bool{CALLS.with_borrow(|v|v.contains(&s))}
struct Config{audio_playback_file:String}
struct Session<'a>{tmp:&'a Path,config:Config}
mod root {
    pub struct Client<'a>{pub socket:&'a str}
    pub fn current_user()->&'static str {
        if super::mode()=="user_changed" && super::called("stop"){"0"}else{"10"}
    }
}
fn optional(p:&Path)->Result<String>{
    assert_eq!(p,Path::new("this-run").join(CG));
    let token=match mode(){
        "foreign"=>42,
        "switched" if called("stop")=>42,
        "lost_after" if called("live")=>42,
        _=>41,
    };
    Ok(format!("{token}\tapp.a\tA\trestore_app_scope\n"))
}
mod audio_playback{
    #[derive(Default)]pub struct Playback;
    impl Playback{pub fn blocks(&self,_:&str)->super::Result<bool>{Ok(super::mode()=="audio")}}
}
mod procwait{
    use super::*;
    pub fn wait_scan_into(_: &str,_:&str,_:i64,_:i64,_:u32,local:bool,_:&mut io::Sink)->i32{
        if local{note("local");return if mode()=="gone_restarted"{124}else{0}}
        match mode(){"empty"=>0,"unknown"=>2,_=>124}
    }
    pub fn wait_scan_gone(kind:&str,pkg:&str,timeout:i64,stable:i64,user:u32)->i32 {
        assert_eq!((kind,pkg,timeout,stable,user),("pkg","app.a",500,50,10));
        note("scan");
        if mode()=="remaining" || (mode()=="legacy" && !called("retire")){124}else{0}
    }
}
mod cgfreezer{pub mod coordinator{
    use super::super::*;
    pub fn call(socket:&str,op:&str,args:&[String])->Result<String>{
        assert_eq!((socket,op),("this-run.sock","retireOpaqueStop"));
        assert_eq!(args,["10","app.a","41"]);
        note("retire");
        match mode(){"rpc"=>Err(invalid()),"invalid"=>Ok("?".into()),"none"=>Ok("0".into()),_=>Ok("1".into())}
    }
}}
mod log{pub enum Level{Info}}
fn log(_:log::Level,_:&str)->Result{note("logged");Ok(())}
''' + section(guard, 'fn check(', 'fn enabled(') + section(guard, 'fn restore_token(', '#[test]')
         + section(guard, 'fn stop_scanned(', '#[test]')
         + section(guard, 'enum StopBoundary', "impl Package<'_>") + r'''
impl Package<'_>{
    fn force_stop(&self)->Option<StopReceipt>{
        note("stop");
        match mode(){
            "denied"=>None,"gone"|"gone_restarted"=>Some(StopReceipt::Gone),
            _=>Some(StopReceipt::Accepted),
        }
    }
    fn live(&self)->Option<(bool,bool)>{
        note("live");
        match mode(){"unknown_live"=>None,"top"=>Some((true,false)),"restart"=>Some((false,true)),
            _=>Some((false,false))}
    }
''' + section(guard, '    fn local_absent(', '    fn stable(') + r'''
}
#[test]
fn payload_stop() {
    let pkg=Package{client:root::Client{socket:"this-run.sock"},user:"10",name:"app.a",verify:"700"};
    let job=Session{tmp:Path::new("this-run"),config:Config{audio_playback_file:"enabled".into()}};
    for (mode,result,events) in [
        ("empty",Some(false),""),("unknown",None,""),("audio",None,""),("foreign",None,""),
        ("denied",None,"stop"),("switched",None,"stop"),("user_changed",None,"stop"),
        ("gone",Some(true),"stop local"),("gone_restarted",None,"stop local"),
        ("legacy",None,"stop scan"),("rpc",None,"stop retire"),("invalid",None,"stop retire"),
        ("none",Some(true),"stop retire scan live"),
        ("remaining",None,"stop retire logged scan"),
        ("top",None,"stop retire logged scan live"),("restart",None,"stop retire logged scan live"),
        ("unknown_live",None,"stop retire logged scan live"),("lost_after",None,"stop retire logged scan live"),
        ("accepted",Some(true),"stop retire logged scan live"),
    ]{
        MODE.with(|m|m.set(mode));CALLS.with_borrow_mut(|v|v.clear());
        let boundary=if mode=="legacy"{StopBoundary::LegacyImeRetry}else{StopBoundary::PayloadEnd};
        assert_eq!(pkg.stop_if_live(10,&job,"41",boundary).ok(),result,"{mode}");
        CALLS.with_borrow(|v|assert_eq!(v.join(" "),events,"{mode}"));
    }
    CALLS.with_borrow_mut(|v|v.clear());
    assert!(pkg.stop_for_prepare(10));
    CALLS.with_borrow(|v|assert_eq!(v.join(" "),"stop scan live"));
}
''')

    def test_preflight_exclusive_services_and_shared_identity(self):
        src = (JAVA / 'GuardEvents.java').read_text(encoding='utf8')
        methods = section(src, '    private static boolean isPackageProcess(', '    static boolean isStartOk(')
        start = section(src, '            case "startPreflight": {', '            case "stopPostflight":')
        run_observer('GuardPreflight', r'''
class GuardPreflight {
    static String trace;
    static boolean playing;
    static PackageInfo first, full;
    static String[] owners;
    static final String PKG = "org.demo";
    static class ComponentInfo { String processName=PKG; }
    static class ServiceInfo extends ComponentInfo {
        static final int FLAG_EXTERNAL_SERVICE=4, FLAG_ISOLATED_PROCESS=8;
        int flags;
    }
    static class ApplicationInfo extends ComponentInfo { static final int FLAG_PERSISTENT=8; int uid=1012345, flags; }
    static class PackageInfo {
        String packageName=PKG, sharedUserId;
        long firstInstallTime=7, lastUpdateTime=11;
        ApplicationInfo applicationInfo=new ApplicationInfo();
        ComponentInfo[] activities, receivers, providers;
        ServiceInfo[] services;
    }
    static class PackageManager {
        static final int GET_SERVICES=1, GET_ACTIVITIES=2, GET_RECEIVERS=4, GET_PROVIDERS=8;
        String[] getPackagesForUid(int uid) {
            if (uid!=1012345) throw new AssertionError("wrong owner query");
            trace+="O"; return owners;
        }
    }
    static class PackageManagerHidden extends PackageManager {
        PackageInfo getPackageInfoAsUser(String pkg,int flags,int user) {
            if (!PKG.equals(pkg)||user!=10) throw new AssertionError("wrong user or package");
            if (flags==1) { trace+="S"; return first; }
            if (flags!=15) throw new AssertionError("partial components");
            trace+="F"; return full;
        }
    }
    static class Refine { static PackageManagerHidden unsafeCast(PackageManager p){return (PackageManagerHidden)p;} }
    static class HiddenApiHelper { static Object getContext(){return null;} }
    static class PackageManagerUtil {
        static PackageManagerUtil getPackageManager(Object c){return new PackageManagerUtil();}
        PackageManager packageManager(){return new PackageManagerHidden();}
    }
    static class AudioPlaybackGuard {
        static boolean blocks(int user,String pkg){trace+="A";return playing;}
    }
    static void wakeLock(String id,boolean hold){if(!hold)throw new AssertionError();trace+="W";}
    static String request(int user,String pkg,String[] a) {
        switch (a[0]) {
''' + start + r'''
            default: throw new AssertionError();
        }
    }
''' + methods.replace('android.content.pm.', '') + r'''
    static void reset() {
        playing=false; owners=new String[]{PKG}; first=new PackageInfo(); full=new PackageInfo();
    }
    static void check(String result,String expected) {
        trace="";
        String got=request(10,PKG,new String[]{"startPreflight","10",PKG,"1"});
        if(!got.equals(result)||!trace.equals(expected)) throw new AssertionError(got+" / "+trace);
    }
    public static void main(String[] args) {
        reset();playing=true;check("BLOCK","A");
        playing=false;check("1012345 exclusive","ASOW");
        owners=new String[]{PKG,"org.other"};check("1012345 leaf","ASOFW");
        full.providers=new ComponentInfo[]{new ComponentInfo()};
        full.providers[0].processName="custom";check("1012345 opaque","ASOFW");
        full.applicationInfo.uid++;check("UNKNOWN","ASOF");
        reset();first.sharedUserId=full.sharedUserId="declared";check("1012345 leaf","ASFW");
        full.lastUpdateTime++;check("UNKNOWN","ASF");
        reset();first.applicationInfo.flags=full.applicationInfo.flags=8;
        full.receivers=new ComponentInfo[]{null};check("1012345 opaque","ASFW");
        full=null;check("UNKNOWN","ASF");
        reset();owners=null;check("UNKNOWN","ASO");
        owners=new String[]{"org.other"};check("UNKNOWN","ASO");
        reset();first.applicationInfo.uid=12345;check("UNKNOWN","AS");
        reset();first.packageName="other";check("UNKNOWN","AS");
        reset();ServiceInfo service=new ServiceInfo();first.services=new ServiceInfo[]{service};
        service.flags=4;check("1012345 opaque","ASOW");
        service.flags=8;service.processName=PKG+":child";check("1012345 exclusive","ASOW");
        service.processName="custom";check("1012345 opaque","ASOW");
    }
}
''')

    def test_guard_postflight_always_releases(self):
        src = (JAVA / 'GuardEvents.java').read_text(encoding='utf8')
        methods = section(src, '    private static String restoreWake(', '    static String facts(')
        program = r'''
class Postflight {
    static int releases;
    static class AppWakeBlockUtil {
        static boolean hasPersistedPackage(int user,String pkg){return !pkg.equals("skip");}
        static String restorePersistedPackage(int user,String pkg,String reason){
            if(pkg.equals("exception"))throw new IllegalStateException("wake failed");
            return pkg;
        }
    }
    static String wakeLock(String key,boolean hold){
        if(!key.equals("71") || hold)throw new AssertionError();
        releases++;
        return "true";
    }
''' + methods + r'''
    public static void main(String[] args) throws Exception {
        for(String value:new String[]{"skip","failure","success","exception"}){
            int before=releases;
            try{
                String reply=stopPostflight(0,value,"restore_app_scope","71");
                if(value.equals("exception") || !reply.equals(value.equals("skip")?"SKIP":value))
                    throw new AssertionError();
            }catch(IllegalStateException e){
                if(!value.equals("exception") || !"wake failed".equals(e.getMessage()))throw e;
            }
            if(releases != before+1)throw new AssertionError();
        }
    }
}
'''
        with tempfile.TemporaryDirectory() as tmp:
            fixture = pathlib.Path(tmp) / 'Postflight.java'
            fixture.write_text(program, encoding='utf8')
            subprocess.run(['javac', fixture.name], cwd=tmp, check=True)
            subprocess.run(['java', 'Postflight'], cwd=tmp, check=True, timeout=10)

    def test_lost_postflight_keeps_independent_unlock_obligation(self):
        wake = section(source('coord_release'), 'fn wake(', 'pub(super) fn stop(')
        cleanup = section(source('coord_events'), 'pub(super) fn postflight_owns_lock', 'fn parse_rename(')
        run_host(r'''
use std::{io,fmt::Write,cell::{Cell,RefCell}};
fn invalid()->io::Error{io::ErrorKind::InvalidData.into()}
fn sanitize(s:&str)->&str{s}
fn is_ok(_: &str,_:&str)->bool{false}
mod service{pub fn streaming()->bool{true}}
#[derive(Default)]
struct Watch{wake:bool}
struct Events(RefCell<Watch>);
impl Events{
    fn close_reader(&self){}
    fn watch(&self)->std::cell::RefMut<'_,Watch>{self.0.borrow_mut()}
}
struct Session{events:Events,token:i32,user:i32,pkg:String,owner:String}
thread_local!{
    static CALLS:RefCell<Vec<String>>=RefCell::new(Vec::new());
    static LOST:Cell<bool>=Cell::new(false);
}
fn dex(op:&str,args:&[&str])->io::Result<String>{
    CALLS.with(|c|c.borrow_mut().push(op.to_owned()));
    match op{
        "stopPostflight" if LOST.with(|l|l.get())=>Err(io::ErrorKind::BrokenPipe.into()),
        "stopPostflight"=>Ok("SKIP".into()),
        "wakeLock"=>{assert_eq!(args,["42","false"]);Ok("true".into())},
        _=>panic!("unexpected call")
    }
}
mod events {use super::*;
''' + cleanup + '}\n' + wake + r'''
#[test]
fn independent_cleanup_only_on_loss(){
    for lost in [true,false]{
        LOST.with(|l|l.set(lost));
        let s=Session{events:Events(RefCell::new(Watch{wake:true})),token:42,user:0,
            pkg:"app.test".into(),owner:"restore_app_scope".into()};
        assert_eq!(wake(&s,&mut String::new()).is_err(),lost);
        events::stop_events(&s);
        let mut expected=vec!["stopPostflight"];
        if lost{expected.push("wakeLock");}
        CALLS.with(|c|assert_eq!(c.take(),expected));
    }
}
''')

    def test_preflight_lock_moves_or_unwinds(self):
        body = section(source('coordinator'), '#[derive(Default)]\nstruct PendingCpuLock', 'fn bind(')
        run_host(r'''
use std::sync::Mutex;
static RELEASED: Mutex<Vec<String>> = Mutex::new(Vec::new());
fn dex(op:&str,args:&[&str])->Result<(),()> {
    assert_eq!(op,"wakeLock");
    assert_eq!(args[1],"false");
    RELEASED.lock().unwrap().push(args[0].into());
    Ok(())
}
''' + body + r'''
#[test]
fn failed_start_releases_but_handoff_does_not() {
    drop(PendingCpuLock(Some(42)));
    let mut adopted = PendingCpuLock(Some(43));
    assert_eq!(adopted.0.take(),Some(43));
    drop(adopted);
    assert_eq!(*RELEASED.lock().unwrap(),vec!["42".to_string()]);
}
''')

    def test_release(self):
        # Exercise actual stop_snapshot, restore_package and action orchestration.
        # A failed END may have thawed the parent: never rescue or resend it.
        run_host(common() + module('actions') + module('release') + r'''
#[derive(Default)]
struct Fixture {
    steps:Vec<String>, samples:std::collections::VecDeque<char>,
    corrections:usize, read:usize, ends:usize, stop_ok:bool, muted:bool, mode:&'static str,
}
static FIX:Mutex<Option<Fixture>>=Mutex::new(None);
fn with<T>(f:impl FnOnce(&mut Fixture)->T)->T{
    f(FIX.lock().unwrap().as_mut().unwrap())
}
mod refresh{
    use super::*;
''' + rename_owner() + r'''
    pub(super) fn run(_: &mut State,_:i32,_:&str,reason:&str,_:i32,_:i32,_:bool,_:i64,owner:Option<RenameOwner>)->Out {
        assert!(owner.is_none());
        assert_eq!(reason,"local_read_complete");
        with(|f|f.steps.push("refresh".into()));
        Ok(String::new())
    }
}
mod service {pub fn streaming()->bool{false}}
fn stop_events(_: &Session){}
fn end_scope(s:&Session)->io::Result<()>{
    assert_eq!((s.user,s.pkg.as_str(),s.token),(0,"com.test.app",2));
    with(|f|{f.steps.push("end".into());f.ends+=1;require(f.stop_ok)})
}
fn frame(op:&str,entries:&[Entry],_:u64)->Out{
    assert_eq!(op,"THAW_SESSION 1500 FINAL");
    assert_eq!(entries.len(),1);
    let status=with(|f|if f.mode=="kept"{"kept"}else{"restored"});
    Ok(format!("CGFREEZER_SESSION_ENTRY index=0 pid=7 result={status}\nCGFREEZER_SESSION_DONE checked=1 failed=0\nCGFREEZER_SESSION_COMMIT token=2 retired=false"))
}
fn journal(op:&str,_:&[Entry])->Out{
    match op {
        "DEL 2"=>return Ok(String::new()),
        "PROC 7"=>return Ok("10001 42".into()),
        "CORRECT\n7\t10001\t42\tcom.test.app\tleaf/pid_7/cgroup.freeze\t\t"=>return Ok("true".into()),
        "CHECK_PIDS\n7 10001 42"=>return Ok("1".into()),
        _=>assert_eq!(op,"READ")
    }
    with(|f|f.read+=1);
    Ok(String::new())
}
fn dex(op:&str,args:&[&str])->Out{
    if op!="wake"{assert!(STATE.get().unwrap().try_lock().is_ok(),"held lock at {op}");}
    with(|f|f.steps.push(op.into()));
    match op {
        "wchan"=>Ok("7".into()),
        "verify"=>Ok("verified".into()),"wake"=>Ok("SKIP".into()),
        "audio"=>Ok(with(|f|f.muted.to_string())),
        "observerStop"=>{
            assert_eq!(args,["1","0","com.test.app"]);
            Ok("PROCESS_OBSERVER_DONE reason=test\n".to_owned()+&result("observer-stop",true,1,[-1;5],Some((true,true)),None))
        }
        "netStop"=>{
            assert_eq!(args,["3","0","com.test.app"]);
            Ok(result("uidnet-stop",true,3,[-1;5],Some((true,true)),None))
        }
        _=>panic!("unexpected action {op}"),
    }
}
fn native(cmd:&str,_:u64)->Out{
    with(|f|match cmd{
        "WCHAN_PID_LIST 0 7 frozen"=>Ok("CGFREEZER_WCHAN_ENTRY user=0 pid=7 uid=10001 expect=frozen match=false freezeKind=unknown\nCGFREEZER_WCHAN_DONE user=0 expect=frozen ok=false".into()),
        "WCHAN_PID_LIST 0 7 thawed"=>match f.samples.pop_front().expect("extra WCHAN probe"){
            'B'=>Ok("CGFREEZER_WCHAN_ENTRY user=0 expect=thawed pid=7 uid=10001 match=false freezeKind=v2\nCGFREEZER_WCHAN_DONE user=0 expect=thawed ok=false reason=expect_mismatch mismatch=1".into()),
            'G'=>Ok("CGFREEZER_WCHAN_ENTRY user=0 pid=7 uid=10001 expect=thawed match=true freezeKind=unknown\nCGFREEZER_WCHAN_DONE user=0 expect=thawed ok=true mismatch=0".into()),
            'U'=>Ok("CGFREEZER_WCHAN_ENTRY user=0 pid=7 uid=10001 expect=thawed match=true freezeKind=unknown\nCGFREEZER_WCHAN_DONE user=0 expect=thawed ok=true unknown=1".into()),
            'E'=>Err(invalid()),
            _=>panic!()
        }
        "THAW_BATCH com.test.app 0 700 7:10001:42:leaf/pid_7/cgroup.freeze"=>{
            f.corrections+=1;
            if f.mode=="lost"{return Err(invalid());}
            let pid=if f.mode=="wrong"{70}else{7};
            Ok(format!("CGFREEZER_THAW_BATCH_ENTRY index=0 pid={pid} ok=true\nCGFREEZER_THAW_BATCH_DONE ok=true checked=1 restored=1 failed=0"))
        }
        "THAW_PKG com.test.app 0 700"=>{f.corrections+=1;Ok("CGFREEZER_THAW_PKG_DONE ok=true package=com.test.app user=0".into())}
        "RESUME_PIDS com.test.app 0 7,8"=>{f.steps.push("resume".into());Ok("CGFREEZER_RESUME_DONE ok=true pidfdRequired=true".into())}
        _=>panic!("unexpected command {cmd}")
    })
}
#[test]
fn ordered_release_and_correction(){
    for (restore,stop_ok,samples,budget,expected,count) in [
        (true,false,"",2,false,0),
        (true,true,"BG",1,true,1),(true,true,"BB",1,false,1),
        (true,true,"BBB",2,false,2),(true,true,"BBG",2,true,2),
        (true,true,"B",0,false,0),(true,true,"U",1,true,0),(true,true,"E",1,false,0),
        (false,true,"B",2,true,0),(false,false,"",2,false,0)
    ] {
        *FIX.lock().unwrap()=Some(Fixture{samples:samples.chars().collect(),stop_ok,..Default::default()});
        let s=Session{user:0,pkg:"com.test.app".into(),token:2,submitted:true,active:true,
            owner:if restore{"restore_app_scope"}else{"backup_app_scope"}.into(),..Default::default()};
        *locked().unwrap()=State::default();
        locked().unwrap().sessions.insert(2,s);
        let raw=actions::release_request(actions::Request {
            user:0, pkg:"com.test.app", observer:1, cgroup:2, net:3, timeout:1000,
            attempts:budget, paused:"7,8", sample:true, thaw:700, verify:true,
        }).unwrap();
        assert_eq!(is_ok(&raw,"backup-guard-release"),expected,"{raw}");
        assert!(raw.contains(&format!("cgroupOk={expected}")),"{raw}");
        assert_eq!(locked().unwrap().sessions.contains_key(&2),!stop_ok);
        with(|f|{
            assert_eq!((f.corrections,f.read,f.ends),(count,count,1));
            assert!(f.samples.is_empty());
            assert!(f.steps.starts_with(&["refresh".into(),"wchan".into(),"observerStop".into(),"verify".into(),"end".into()]));
            assert!(f.steps.ends_with(&["netStop".into(),"resume".into()]));
        });
    }
    fs::create_dir_all("leaf/pid_7").unwrap();
    fs::write("leaf/pid_7/cgroup.freeze","1").unwrap();
    // Each WCHAN probe consumes one queued response. Unexpected probes panic;
    // an unconsumed sample means the corrective check never ran.
    for (mode,samples,ok,corrections) in [
        ("kept","B",true,0),("untouched","B",true,0),("leaf","BG",true,1),
        ("leaf","BBB",false,2),("wrong","B",false,1),("lost","B",false,1)
    ]{
        *FIX.lock().unwrap()=Some(Fixture{samples:samples.chars().collect(),stop_ok:true,mode,..Default::default()});
        let e=Entry{pid:7,uid:10001,birth:42,path:"leaf/pid_7/cgroup.freeze".into(),
            original:if mode=="kept"{"1"}else{"0"}.into(),saw_thaw:mode!="untouched",..Default::default()};
        let s=Session{user:0,pkg:"com.test.app".into(),token:2,submitted:true,active:true,entries:vec![e],
            owner:if mode=="kept"{"restore_app_scope"}else{"backup_app_scope"}.into(),..Default::default()};
        *locked().unwrap()=State::default();
        locked().unwrap().sessions.insert(2,s);
        let raw=actions::release_request(actions::Request {
            user:0, pkg:"com.test.app", observer:1, cgroup:2, net:3, timeout:1000,
            attempts:2, paused:"-", sample:true, thaw:700, verify:true,
        }).unwrap();
        assert_eq!(is_ok(&raw,"backup-guard-release"),ok,"{raw}");
        with(|f|{assert_eq!((f.corrections,f.read,f.ends),(corrections,0,1));assert!(f.samples.is_empty());});
    }
    with(|f|f.muted=true);
    assert!(!actions::kill_ok(&actions::kill(&mut State::default(),0,"com.test.app",7,700,"test").unwrap()));
    assert!(actions::resume(0,"com.test.app","7,0").is_err());
}
''')

    def test_idle_native_scope_still_requires_end(self):
        scope = source('scope_client')
        run_host(common() + r'''
fn dex(_:&str,_:&[&str])->Out{unreachable!()}
#[test]
fn scope_matrix(){
    for i in 0..16 {
        let mut s=Session{owner:"restore_app_scope".into(),submitted:i&8!=0,native_uid:i&1!=0,guard:i&2!=0,..Default::default()};
        if i&4!=0{s.entries.push(Entry::default());}
        assert_eq!(s.needs_end(),i&9!=0||i&6==6);
    }
}
mod wire{
    use super::*;
    use std::io::ErrorKind;
    static CALLS:Mutex<Vec<Vec<u8>>>=Mutex::new(Vec::new());
    fn request(reply:&str,frame:&[u8],_:&mut Option<Peer>,_:Instant)->io::Result<Vec<u8>>{
        CALLS.lock().unwrap().push(frame.to_vec());
        Ok(reply.as_bytes().to_vec())
    }
''' + section(scope, 'const BACKOFF:', 'pub(crate) fn socket(') + section(scope, 'fn remaining(', 'pub(crate) fn legacy_address(') + section(scope, 'fn admit(', 'pub(crate) fn leases(') + r'''
    #[test]
    fn exact_scope_exchange(){
        let mut waits=vec![];let mut calls=0;
        assert_eq!(admit(true,||{calls+=1;Ok(if calls<=6 {b"CGFREEZER_SCOPE result=BUSY\n".to_vec()}else{b"CGFREEZER_SCOPE result=PARENT\n".to_vec()})},|v|{waits.push(v);Ok(())}).unwrap(),"PARENT");
        assert_eq!(waits,[2,4,8,16,32,64]);
        for raw in ["","ERROR\n","CGFREEZER_SCOPE result=BUSY","CGFREEZER_SCOPE result=RELEASED",
                    "CGFREEZER_SCOPE result=LEAF\n","CGFREEZER_SCOPE result=RELEASED\r\n",&"x".repeat(128)]{
            CALLS.lock().unwrap().clear();
            assert!(end(raw,0,"com.test.app",2).is_err());
            assert_eq!(CALLS.lock().unwrap().as_slice(),[b"SCOPE_END 0 com.test.app -1 2\n".to_vec()]);
        }
        CALLS.lock().unwrap().clear();
        assert!(end("",0,"com.test.app",-1).is_err());
        assert!(begin("ERROR\n",0,"com.test.app",10000,2,"exclusive-respawn").is_err());
        end("CGFREEZER_SCOPE result=RELEASED\n",0,"com.test.app",2).unwrap();
        assert_eq!(CALLS.lock().unwrap().as_slice(),[
            b"SCOPE_BEGIN 0 com.test.app 10000 2 exclusive-respawn\n".to_vec(),b"SCOPE_END 0 com.test.app -1 2\n".to_vec()]);
    }
}
''')

    def test_new_v1_receipt_uses_exact_managed_group(self):
        run_host(common() + r'''
fn dex(_:&str,_:&[&str])->Out{unreachable!()}
#[test]
fn managed_group(){
    let row="CGFREEZER_FREEZE_DONE ok=true backend=v1 pid=7 path=/sys/fs/cgroup/freezer/cgroup.procs groupState=/sys/fs/cgroup/freezer/speedbackup_frozen_7/freezer.state";
    assert_eq!(managed_path(row,7),"/sys/fs/cgroup/freezer/speedbackup_frozen_7/cgroup.procs");
    for bad in [row.replace("pid=7","pid=70"), row.replace("ok=true","ok=false"),
                row.replace("backend=v1","backend=v2"),row.replace("frozen_7","frozen_8")]{
        assert!(managed_path(&bad,7).is_empty());
    }
}
''')

    def test_main_frame_reuse_matches_daemon_protocol(self):
        refresh = source("coord_refresh")
        run_host(common() + r'''
fn dex(_:&str,_:&[&str])->Out{unreachable!()}
fn native(command:&str,_:u64)->Out{Ok(command.to_string())}
fn run_dir()->std::path::PathBuf{panic!("exact refresh cannot use scan retry")}
impl events::Observer {
    fn rearm_child(&self,_:i32,_:i64,_:i32){panic!("unexpected child rearm for accepted frame")}
}
mod refresh {
use super::*;
''' + rename_owner() + section(refresh, 'const NOT_READY', 'fn key(') + section(
            refresh, '    #[test]\n    fn rearm_only_before_mutation()',
            '    #[test]\n    fn complete_rows_require_one_valid_receipt()') + r'''
#[test]
fn exact_main_frame(){
    for n in [i32::MAX,7,0,i32::MIN] {
        let pkg=if n==i32::MAX{"a.".to_string()+&"b".repeat(126)}else{"a.b".into()};
        let birth=if n==7{1}else{i64::MAX};
        for v1 in [true,false]{
            let s=Session{pkg:pkg.clone(),user:n,token:n,v1,..Default::default()};
            let owner=Some(RenameOwner { token:n, main_only:true });
            let raw=request(&s,1000,n,true,birth,owner,false,false);
            if n<=1{assert!(raw.is_err());continue;}
            let suffix=if v1{"observer-main-v1"}else{"observer-main-v2"};
            assert_eq!(raw.unwrap().unwrap(),format!("FREEZE_PKG_REFRESH {pkg} {n} 1000 {n} {birth} {n} {suffix}"));
            let child=Some(RenameOwner { token:n, main_only:false });
            let raw=request(&s,1000,n,true,birth,child,false,false);
            let suffix=if v1{"observer-v1"}else{"observer-v2"};
            assert_eq!(raw.unwrap().unwrap(),format!("FREEZE_PKG_REFRESH {pkg} {n} 1000 {n} {birth} {n} {suffix}"));
        }
    }
}
}
''')

    def test_full_scan_retry_is_session_local_and_never_replays_a_pid(self):
        refresh = source("coord_refresh")
        code = section(refresh, 'const NOT_READY', 'fn key(')
        proof = section(refresh, '#[derive(Default)]\npub(super) struct Proof', 'pub(super) fn full(')
        admission = section(refresh, '        if inventory && raw.contains(', '        let rows = parse(s, &raw);')
        fixture = common()
        marker = section(source('coordinator'), 'fn mark(', 'impl State').replace('.mode(0o600)', '')
        fixture = fixture[:fixture.index('fn mark(')] + marker + fixture[fixture.index('impl State'):]
        fixture = fixture.replace('assert_eq!(pid,7);42', 'let _=pid;42')
        run_host(fixture + r'''
fn dex(_:&str,_:&[&str])->Out{unreachable!()}
fn run_dir()->std::path::PathBuf {
    std::env::current_dir().unwrap()
}
static CALLS:Mutex<usize>=Mutex::new(0);
fn native(command:&str,_:u64)->Out{
    *CALLS.lock().unwrap()+=1;
    match command {
        "FREEZE_PKG_REFRESH a.b 0 1000" => Ok("CGFREEZER_FREEZE_PKG_BEGIN ok=true package=a.b user=0 scanned=1 pids=32:10088:a.b\nCGFREEZER_FREEZE_PKG_ENTRY ok=false pid=32 reason=identity_unverified package=a.b user=0 uid=10088 process=a.b startTime=234 mutation=false specialization=true\nCGFREEZER_FREEZE_PKG_DONE ok=false package=a.b user=0 scanned=1 checked=1 frozen=0 alreadyFrozen=0 failed=1 reason=all_failed".into()),
        _=>panic!("{command}")
    }
}
impl events::Observer {
    fn rearm_child(&self,_:i32,_:i64,_:i32){panic!("unexpected rearm")}
}
mod refresh {
use super::*;
''' + rename_owner() + code + proof + r'''
fn integrity(st:&State,a:Vec<&str>)->Out {
    match "cgroupFreezeIntegrity" {
''' + section(source("coordinator"), '        "cgroupFreezeIntegrity" => Ok(', '        "hasActivePrimaryAppScopeSession" =>') + r'''
        _=>unreachable!(),
    }
}
fn admission(s:&Session,raw:String,inventory:bool,mut proof:Option<&mut Proof>)->Out{
    let token=s.token;
    let mut out=String::new();
''' + admission + r'''
    Err(invalid())
}
#[test]
fn publication_or_hard(){
    let s=Session{owner:"restore_app_scope".into(),user:0,pkg:"a.b".into(),token:71,
        native_uid:true,observed_uid:10088,active:true,respawn:true,v2:true,..Default::default()};
    for marker in [".cgroup_freezer_warning",".cgroup_freezer_tainted",""] {
        if !marker.is_empty(){fs::write(run_dir().join(marker),"test").unwrap();}
        *CALLS.lock().unwrap()=0;
        let reply=request(&s,1000,-1,false,-1,None,false,true).unwrap().unwrap();
        assert!(reply.contains("reason=all_failed"));
        let mut proof=Proof::default();
        for raw in [reply.replace("mutation=false","mutation=true"),reply.replace("startTime=234","startTime=0"),
                    reply.replace("uid=10088","uid=10089"),format!("{reply} noRetry=true")] {
            assert!(admission(&s,raw,true,Some(&mut proof)).is_err());
        }
        assert!(admission(&s,reply.clone(),false,Some(&mut proof)).is_err());
        assert!(proof.publication.is_none());
        let backup = Session {owner:"backup_app_scope".into(),respawn:false,..s.clone()};
        let released = reply.replace("pid=32 reason=identity_unverified", "pid=32 reason=freeze_failed rc=4")
            .replace("CGFREEZER_FREEZE_PKG_ENTRY ", "CGFREEZER_FREEZE_DONE ok=false pid=32 reason=identity_changed_before_binder mutation=false firstAttempt=true intentReleased=true\nCGFREEZER_FREEZE_PKG_ENTRY ");
        for session in [&s, &backup] {
            let mut fresh = Proof::default();
            for bad in [released.replace(" intentReleased=true",""), released.replace("rc=4","rc=74"),
                        released.replace("firstAttempt=true","firstAttempt=false")] {
                assert!(admission(session,bad,true,Some(&mut fresh)).is_err());
                assert!(fresh.publication.is_none());
            }
            assert!(admission(session,released.clone(),true,Some(&mut fresh)).is_ok());
            assert_eq!(fresh.publication,Some((32,234)));
            assert!(fresh.members.is_none() && fresh.turnover.is_empty());
        }
        let failed=Session{observer_failed:true,..s.clone()};
        assert!(admission(&failed,reply.clone(),true,Some(&mut proof)).is_err());
        assert!(proof.publication.is_none());
        let next=admission(&s,reply,true,Some(&mut proof));
        assert!(next.is_ok());
        if marker==".cgroup_freezer_tainted" {
            let mut st=State::default();
            let other=vec!["backup-read","0","a.b"];
            assert_eq!(integrity(&st,vec![]).unwrap(),"CGROUP_INTEGRITY_FAILED\n");
            assert_eq!(integrity(&st,other.clone()).unwrap(),"CGROUP_INTEGRITY_FAILED\n");
            fs::remove_file(run_dir().join(marker)).unwrap();
            st.fail_observer(0,"other.app","observer-event-unconfirmed",None);
            assert!(integrity(&st,other.clone()).unwrap().starts_with("CGROUP_INTEGRITY_OK "));
            for args in [vec![],vec!["backup-read","0","other.app"],vec!["restore","0","a.b"]] {
                assert_eq!(integrity(&st,args).unwrap(),"CGROUP_INTEGRITY_FAILED\n");
            }
            let failed=run_dir().join(".cgroup_attempt_failed");
            fs::write(&failed,"").unwrap();
            assert_eq!(integrity(&st,other.clone()).unwrap(),"CGROUP_INTEGRITY_FAILED\n");
            fs::remove_file(&failed).unwrap();
            st.poisoned=true;
            assert_eq!(integrity(&st,other.clone()).unwrap(),"CGROUP_INTEGRITY_FAILED\n");
            st.poisoned=false;
            fs::write(run_dir().join(marker),"different").unwrap();
            assert_eq!(integrity(&st,other).unwrap(),"CGROUP_INTEGRITY_FAILED\n");
        }
        assert_eq!(proof.publication,Some((32,234)));
        assert!(proof.members.is_none() && proof.turnover.is_empty());
        assert_eq!(*CALLS.lock().unwrap(),1);
        if !marker.is_empty(){fs::remove_file(run_dir().join(marker)).unwrap();}
    }
}
}
''')

    def test_fragmented_and_oversized_leaf_receipts(self):
        # Production reply buffer and one-shot sender, with only the
        # Linux cancellation descriptor replaced by a host stub.
        core = source('local_core')
        reply = section(core, 'pub(super) enum Reply', 'pub(crate) fn call(')
        reply = reply.replace('pub(super) ', '')
        run_host(r'''
use std::{io::{self,Write},sync::mpsc,thread,net::Shutdown};
struct PipeReader;
struct UnixStream;
impl PipeReader{fn as_raw_fd(&self)->i32{1}}
impl UnixStream{
    fn as_raw_fd(&self)->i32{2}
    fn shutdown(&self,_:Shutdown)->io::Result<()>{unreachable!()}
    fn flush(&mut self)->io::Result<()>{unreachable!()}
    fn write(&mut self,_:&[u8])->io::Result<usize>{unreachable!()}
}
fn error()->io::Error{io::ErrorKind::BrokenPipe.into()}
''' + reply + r'''
#[test]
fn read_bounded_fragments(){
    for size in [0,1,4095,4096,4097,262144,262145] {
        let (tx,rx)=mpsc::channel();
        let mut peer=Reply::Local{cancel:PipeReader,result:Some(tx),bytes:Vec::new()};
        let data=vec![42;size];
        let write=data.chunks(31).try_for_each(|b|peer.write_all(b));
        drop(peer);
        if size>262144 {assert!(write.is_err() && rx.recv().is_err())}
        else {assert_eq!(rx.recv().unwrap(),data);}
    }
    let (tx,rx)=mpsc::channel();
    let mut peer=Reply::Local{cancel:PipeReader,result:Some(tx),bytes:Vec::new()};
    drop(rx);
    assert!(peer.finish().is_err());
    assert!(peer.write_all(b"retry").is_err());
}
''')

    def test_exact_and_renamed_observer_events(self):
        src = source('coord_events')
        # Compile the actual reader loop and event logic. Replace child pipes
        # and /proc readers, retaining all admission and ownership checks.
        # Exercise the low-level event primitives independently of the higher-level
        # observerEvent dispatcher that now consumes them.
        event = (section(src, 'use super::*;', '#[path = "coord_verdict.rs"]')
                 + section(src, '#[derive(Debug, Default)]\nstruct Watch', 'pub(super) fn start_events(')
                 + section(src, '#[derive(Debug, PartialEq, Eq)]\nenum RenameHint', 'fn watch_rename(')
                 + '''fn fixture_reader(owner:&Arc<Observer>, token:i32, user:i32, pkg:&str,
                                uid:i32, stdout:&[u8])->io::Result<()> {\n'''
                 + section(src, 'let mut reader = BufReader::new(stdout);', 'fn cmdline(')
                 + '''fn cmdline(_:i32)->String{ F.with_borrow(|f|f.name.to_owned()) }
fn uid_of(_:i32)->i32 { F.with_borrow(|f|f.uid) }
'''
                 + section(src, "fn primary<'a>", 'fn verify_supplement(')
                 + src[src.index('fn retiring_entry('):])
        # Replace only the pipe write, preserving production validation and encoding.
        pipe = """        self.child
            .as_mut()
            .and_then(|c| c.stdin.as_mut())
            .is_some_and(|stdin| stdin.write(&frame).is_ok_and(|n| n == 12))"""
        self.assertEqual(event.count(pipe), 1, "expected one Watch::write_hint pipe write")
        event = event.replace(pipe, "        F.with_borrow_mut(|f|f.hints.push(frame)); true")
        # The standalone fixture places events at crate root. Use the same
        # package-name predicate that lives one module higher on Android.
        freezer = (ROOT / "rust/src/bin/cgfreezer.rs").read_text(encoding="utf8")
        event = section(freezer, "fn is_package_process_name(", "// Android's app zygote") + event.replace(
            "super::super::is_package_process_name(", "is_package_process_name(")
        event = event.replace('fs::symlink_metadata(format!("/proc/{pid}"))', 'proc_entry(pid)')
        run_host(common(True) + r'''
#[derive(Default)]
struct Fixture {
    hints:Vec<[u8;12]>, sent:Vec<String>, receipt:&'static str, frozen:bool,
    name:&'static str, uid:i32, refreshes:Vec<(i32,i64)>
}
thread_local!{static F:std::cell::RefCell<Fixture>=Default::default();}
mod libc { pub const ENOENT:i32=2; pub const ESRCH:i32=3; }
fn proc_entry(_:i32)->io::Result<fs::Metadata> { fs::symlink_metadata(".") }
fn journal(op:&str,_:&[Entry])->Out{panic!("unexpected journal command {op}")}
fn dex(op:&str,_:&[&str])->Out{
    assert_eq!(op,"audio");Ok("false".into())
}
fn native(command:&str,_:u64)->Out{
    if command=="SCOPE_PID_COVERED 0 com.fixture 1337 7 42"{
        return Ok(format!("CGFREEZER_SCOPE result={}",F.with_borrow(|f|if f.frozen{"COVERED"}else{"RESCAN"})));
    }
    assert!(command.starts_with("SCOPE_OBSERVER_EVENT 0 com.fixture 10001 1337 7 "));
    if command.ends_with(" bound"){assert!(STATE.get().unwrap().try_lock().is_ok(),"bound event held global lock");}
    F.with_borrow_mut(|f|{
        f.sent.push(command.split_whitespace().last().unwrap().into());
        Ok(format!("CGFREEZER_SCOPE result={}",f.receipt))
    })
}
mod refresh{
    use super::*;
''' + rename_owner() + r'''
    pub(super) fn run(_: &mut State,u:i32,p:&str,reason:&str,_:i32,pid:i32,exact:bool,birth:i64,t:Option<RenameOwner>)->Out{
        assert!(STATE.get().unwrap().try_lock().is_err(),"refresh without state ownership");
        assert_eq!((u,p,pid),(0,"com.fixture",7));
        assert_eq!(exact,birth>0);
        if reason=="native-leaf-main-event"{assert_eq!(t.map(|h|(h.token,h.main_only)),Some((1337,true)));}
        if exact&&birth!=42{return Err(invalid());}
        F.with_borrow_mut(|f|f.refreshes.push((pid,birth)));
        Ok(result("cgroup-refresh",true,-1,[-1;5],None,None))
    }
}
mod events{
''' + event + r'''
    fn reset(){
        *locked().unwrap()=State::default();
        let s=Session{user:0,pkg:"com.fixture".into(),owner:"backup_app_scope".into(),token:1337,
            active:true,native_uid:true,observed_uid:10001,..Default::default()};
        s.events.watch().ready=true;
        locked().unwrap().sessions.insert(1337,s);
        F.replace(Fixture{receipt:"COVERED",frozen:true,name:"com.fixture",uid:10001,..Default::default()});
    }
    fn session(edit:impl FnOnce(&mut Session)){
        edit(locked().unwrap().sessions.get_mut(&1337).unwrap());
    }
    #[test]
    fn interleaved_births(){
        let o=Observer::default();
        o.publish(7,41); o.publish(8,50);
        assert!(o.watch().completed(7,41));assert!(!o.watch().completed(7,42));assert!(!o.watch().completed(0,0));
        for _ in 0..100{o.publish(8,50);}
        assert!(o.watch().completed(7,41));
        for i in 100..132{o.publish(i,i as i64);}
        assert!(!o.watch().completed(7,41));assert!(o.watch().completed(131,131));
    }
    #[test]
    fn exact_callbacks_and_rename(){
        reset();
        let bound=||fast(0,"com.fixture",10001,7,"bound").unwrap();
        assert_eq!(bound(),"COVERED");
        F.with_borrow_mut(|f|f.receipt="TARGET");
        assert_eq!(bound(),"COVERED");
        F.with_borrow_mut(|f|f.frozen=false);
        assert_eq!(bound(),"RESCAN");
        session(|s|s.owner="restore_app_scope".into());
        assert_eq!(bound(),"null");
        session(|s|{s.respawn=true;assert!(s.leaf_events());s.respawn=false;s.owner="backup_app_scope".into();s.native_uid=false;});
        assert_eq!(bound(),"null");
        session(|s|s.native_uid=true);
        assert_eq!(fast(0,"com.fixture",10001,-1,"bound").unwrap(),"null");
        locked().unwrap().poisoned=true;
        assert_eq!(bound(),"null");
        locked().unwrap().poisoned=false;
        session(|s|s.v1=true);
        F.with_borrow_mut(|f|f.frozen=true);
        assert_eq!(bound(),"COVERED");
        F.with_borrow_mut(|f|{assert_eq!(f.sent,["bound","bound","bound"]);assert_eq!(f.refreshes,[(7,-1),(7,-1),(7,42)]);f.name="<pre-initialized>";});
        F.with_borrow_mut(|f|f.receipt="INVALIDATED");
        assert_eq!(bound(),"INVALIDATED");
        let owner=locked().unwrap().sessions[&1337].events.clone();
        let reader=|line:&str|fixture_reader(&owner,1337,0,"com.fixture",10001,line.as_bytes()).unwrap();
        reader("CGFREEZER_RENAME_PID 7 10001 41\n");
        assert!(!owner.watch().completed(7,41));
        reader("CGFREEZER_RENAME_PID 7 10001 42\n");
        assert!(owner.watch().completed(7,42));
        for bad in ["","0","-1","+2","3 ","9223372036854775808"]{
            assert!(parse_rename(&format!("CGFREEZER_RENAME_PID 7 10001 {bad}"),0).is_none());
        }
        assert!(parse_rename("CGFREEZER_RENAME_PID 7 10001 9223372036854775807",0).is_some());
    }
}
''')

    def test_observer_verdict(self):
        # Drive the real verdict, ownership and supplement encoder. The fixture
        # supplies process snapshots, refresh receipts and kernel/RPC responses.
        coordinator = source('coordinator')
        events = source('coord_events')
        # Use the live session queues and their tests. Only the Android
        # watcher process and the event source are provided by the fixture.
        observer = section(events, '#[derive(Debug, Default)]\nstruct Watch {', 'impl Watch {')
        state = (section(coordinator, 'type Out', 'fn proc_birth(')
                 + section(coordinator, '#[derive(Clone, Default, Debug)]', 'fn mark(')
                 + section(coordinator, 'impl State {', 'fn end_scope('))
        route = section(coordinator, '            // Java also reports HARD', '            Ok("OK".into())')
        auth = (section(events, "fn primary<'a>", "fn leaf<'a>")
                + section(events, 'fn backup_owner(', 'fn retiring_entry('))
        fixture = r'''
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
const P: &str = "com.android.chrome";
const U: i32 = 10094;
const N: i32 = 24773;
const B: i64 = 6750008;
const Z: i32 = 24774;
#[derive(Clone, PartialEq, Eq)]
struct Id {
    uid: i32,
    process: String,
    start_time: u64,
}
impl Id {
    fn same_as(&self, other: &Self) -> bool {
        self == other && mode() != "identity_turnover"
    }
}
struct Scan {
    rc: i32,
    pending: Option<(i32, i64)>,
    count: i32,
    identities: BTreeMap<i32, Id>,
}
#[derive(Default)]
struct Fixture {
    mode: &'static str,
    refresh: usize,
    scans: usize,
    rpc: usize,
    names: usize,
    fast: usize,
    marker: usize,
    waits: usize,
    inventory_empty: usize,
    pairs: usize,
    pass_scans: usize,
    hints: Vec<(i32, i64)>,
    prepared: usize,
}
thread_local! {static F: RefCell<Fixture>=Default::default();}
fn mode() -> &'static str {
    F.with_borrow(|f| f.mode)
}
fn after_wake() -> bool {
    F.with_borrow(|f| f.waits != 0)
}
mod speedbackup_native_rs {
    pub mod event_condition {
        use super::super::*;
        pub fn pid_exit_event(pid: i32, limit: Duration, _: bool) -> i32 {
            let missing = if matches!(mode(), "pair_unidentified" | "turnover_mixed") {
                Z
            } else {
                N
            };
            assert_eq!(pid, missing, "event PID used instead of departing member");
            let ms = if mode().starts_with("turnover_") {
                160
            } else {
                48
            };
            assert!(!limit.is_zero() && limit <= Duration::from_millis(ms));
            coordinator::exit_signal();
            F.with_borrow_mut(|f| f.waits += 1);
            0
        }
    }
}
fn both() -> bool {
    mode().starts_with("pair")
}
fn prior() -> bool {
    F.with_borrow(|f| f.refresh == 1)
}
fn members() -> BTreeMap<i32, i64> {
    let mut s = BTreeMap::from([(N, B)]);
    let scans = F.with_borrow(|f| f.scans);
    if mode().starts_with("n03_") && F.with_borrow(|f| f.refresh < 5) {
        return BTreeMap::from([(Z, B + 1)]);
    }
    if mode().starts_with("supp_exit_") && F.with_borrow(|f| f.rpc >= 2 && (f.mode != "supp_exit_late" || f.waits > 0)) {
        return BTreeMap::new();
    }
    if mode().starts_with("empty_")
        && !(mode() == "empty_fork" && F.with_borrow(|f| f.inventory_empty > 0))
    {
        return BTreeMap::new();
    }
    // Populate the new member only as the second observation begins.
    // The first observation and the original refresh both saw an empty UID.
    if mode().starts_with("fork_during_") && scans < 2 {
        return BTreeMap::new();
    }
    if mode() == "recycle_between" && scans >= 2 {
        s.insert(N, B + 1);
    }
    if mode().starts_with("opaque_") {
        s.extend([
            (22649, 6748595),
            (22631, 6748583),
            (22774, 6748665),
            (22832, 6748687),
        ]);
    }
    if both() {
        s.insert(Z, B + 1);
    }
    if mode() == "pair_extra" {
        s.insert(24775, B + 2);
    }
    match mode() {
        "depart_gone" => s.clear(),
        "depart_wait" | "depart_owner" | "turnover_exit" | "turnover_owner"
        | "publication_exit"
            if after_wake() =>
        {
            s.clear()
        }
        "turnover_mixed" | "turnover_reused" => {
            s.insert(Z, B + 1);
        }
        "turnover_unknown" => {
            s.insert(N, 0);
        }
        "depart_reused" if after_wake() => {
            s.insert(N, B + 1);
        }
        "fork" | "fork_pending" | "fork_loss" | "fork_owner" => {
            s.clear();
            s.insert(Z, B + 1);
        }
        _ => {}
    }
    s
}
fn snapshot_package_target(p: i32, _: &str, _: i32) -> Option<Id> {
    if p == N && mode() == "publication_exit" {
        return None;
    }
    if p == Z && mode() == "pair_unidentified" {
        return None;
    }
    let process = match p {
        N | 22649 => P.to_string(),
        22631 | 22774 => format!("{P}:sandboxed_process0"),
        22832 => format!("{P}:privileged_process0"),
        Z => {
            if mode() == "pair_service" {
                format!("{P}:side")
            } else {
                format!("{P}_zygote")
            }
        }
        _ => format!("{P}:child"),
    };
    let uid = match p {
        22631 => 99098,
        22774 => 99099,
        Z if mode() == "pair_bad_uid" => U + 1,
        _ => U,
    };
    members().get(&p)?;
    Some(Id {
        uid,
        process,
        start_time: proc_birth(p) as u64,
    })
}
fn v1_observer_rows(pkg: &str, user: i32, uid: i32, exclusive: bool) -> Scan {
    scan_package_rows(pkg, user, false, Some(uid), exclusive, true)
}
fn scan_package_rows(pkg: &str, u: i32, _: bool, uid: Option<i32>, _: bool, _: bool) -> Scan {
    assert_eq!((pkg, u, uid), (P, 0, Some(U)));
    F.with_borrow_mut(|f| {
        f.scans += 1;
        f.pass_scans += 1;
    });
    let mut ids = BTreeMap::new();
    for &p in members().keys() {
        if prior() && mode() == "opaque_pending" && p == N
            || prior() && mode().starts_with("depart_")
            || mode() == "depart_lingering"
        {
            continue;
        }
        let Some(id) = snapshot_package_target(p, P, 0) else {
            continue;
        };
        ids.insert(p, id);
    }
    let step = F.with_borrow(|f| f.scans);
    if mode() == "fork_owner" && step == 2 {
        coordinator::replace_owner();
    }
    if mode() == "fork_loss" && step == 3 {
        return Scan {
            rc: -1,
            count: 0,
            pending: None,
            identities: BTreeMap::new(),
        };
    }
    let pending = match mode() {
        m if m.starts_with("n03_") => (2..=4).contains(&step),
        "task_pending" | "task_wrong_birth" | "task_second_loss" | "opaque_pending" => step == 1,
        "task_last" | "supp_exit_final" => step < 5,
        "task_new_pending" => step < 7,
        "task_slow_rename" => step < 4,
        "task_unpublished" => true,
        _ => false,
    };
    Scan {
        pending: pending.then_some((
            N,
            if mode() == "task_wrong_birth" || mode() == "task_new_pending" && step < 4 {
                B - 1
            } else {
                B
            },
        )),
        rc: if mode() == "scan_error" {
            -1
        } else if pending {
            -4
        } else {
            0
        },
        count: ids.len() as i32,
        identities: ids,
    }
}
fn proc_birth(pid: i32) -> i64 {
    let delta = if F.with_borrow(|f| f.rpc > 0)
        && ((mode() == "pair_helper_turnover" && pid == Z)
            || (mode() == "main_turnover" && pid == N))
    {
        1
    } else {
        0
    };
    members().get(&pid).copied().unwrap_or(-1) + delta
}
mod coordinator {
    use super::*;
    mod v1_watch {
        #[derive(Debug)]
        pub struct Watch;
    }
    //PROD_STATE
    fn java_mark(st: &mut State, user:i32, pkg:&str, reason:&str) {
        //JAVA_MARK
    }
    #[test]
    fn only_attributable_observer_faults_are_local() {
        F.replace(Fixture { mode:"empty_busy", ..Default::default() });
        let mut s = State::default();
        s.sessions.insert(41, Session { token:41, user:0, pkg:P.into(), active:true,
            owner:"restore_app_scope".into(), ..Default::default() });
        java_mark(&mut s,0,P,"observer-event-task");
        assert!(s.sessions[&41].observer_failed && !s.poisoned);
        assert_eq!(s.active(0,P,-1), vec![41]); // release and fallback exclusion
        assert!(s.unique(0,P).is_none()); // no writer or event authority
        s.sessions.clear();
        java_mark(&mut s,0,P,"observer-event-task");
        assert_eq!(F.with_borrow(|f| f.marker), 2);
        assert!(!s.poisoned && s.active(0,P,-1).is_empty());
        s.sessions.insert(42, Session { token:42, user:0, pkg:P.into(), active:true,
            owner:"backup_app_scope".into(), ..Default::default() });
        s.sessions.insert(43, Session { token:43, user:1, pkg:P.into(), active:true,
            owner:"backup_app_scope".into(), ..Default::default() });
        java_mark(&mut s,0,P,"audio-guard-primary");
        assert!(s.sessions[&42].observer_failed && !s.poisoned);
        assert!(s.unique(1,P).is_some());
        for (user,pkg,reason) in [(-1,P,"audio-guard-primary"),(0,P,"audio-guard-other"),(-1,P,"observer-event-task"),(0,"","observer-event-task"),(0,P,"lease-integrity")] {
            let mut state=State::default();
            java_mark(&mut state,user,pkg,reason);
            assert!(state.poisoned);
        }
    }
    pub(super) fn replace_owner() {
        locked().unwrap().sessions.get_mut(&41).unwrap().events = Default::default();
    }
    pub(super) fn exit_signal() {
        assert!(
            STATE.get().unwrap().try_lock().is_ok(),
            "exit wait held coordinator lock"
        );
        if matches!(mode(), "depart_owner" | "turnover_owner") {
            replace_owner();
        }
    }
    fn mark(_: i32, _: &str, _: &str, _: bool) -> Option<String> {
        F.with_borrow_mut(|f| f.marker += 1);
        None
    }
    fn audio(_: i32, pkg: &str) -> io::Result<bool> {
        Ok(pkg == "com.example.failed")
    }
    fn dex(op: &str, _: &[&str]) -> Out {
        assert_eq!(op, "prepareLeaf");
        assert!(STATE.get().unwrap().try_lock().is_ok());
        F.with_borrow_mut(|f| f.prepared += 1);
        Ok("OK".into())
    }
    fn native(cmd: &str, limit: u64) -> Out {
        assert!(STATE.get().unwrap().try_lock().is_ok());
        if cmd.ends_with(" inventory-pair") {
            assert_eq!(cmd, format!("SCOPE_OBSERVER_EVENT 0 {P} {U} 41 -1 inventory-pair"));
            assert_eq!(limit, 1000);
            let attempt = F.with_borrow_mut(|f| {
                f.pairs += 1;
                assert_eq!(f.pass_scans, 0);
                f.pairs
            });
            if mode() == "empty_paired_owner" {
                replace_owner();
            }
            let result = match mode() {
                "empty_paired_fallback" => "STANDARD",
                "empty_paired_single" => "EMPTY",
                "empty_paired_malformed" => "EMPTY_PAIR extra",
                "empty_paired_loss" => return Err(io::ErrorKind::BrokenPipe.into()),
                "empty_paired_removed" if attempt == 1 => "RESCAN reason=removed",
                "empty_paired_event" if attempt == 1 => "RESCAN reason=parent_event",
                "empty_paired_unknown" => "RESCAN reason=unknown",
                "empty_paired_ok" | "empty_paired_owner" | "empty_paired_event" | "empty_paired_removed" => "EMPTY_PAIR",
                _ => panic!("unexpected inventory-pair"),
            };
            return Ok(format!("CGFREEZER_SCOPE result={result}"));
        }
        if cmd.ends_with(" inventory-empty") {
            assert_eq!(
                cmd,
                format!("SCOPE_OBSERVER_EVENT 0 {P} {U} 41 -1 inventory-empty")
            );
            assert_eq!(limit, 1000);
            let attempt = F.with_borrow_mut(|f| {
                f.inventory_empty += 1;
                assert_eq!(f.pass_scans, 2, "empty probe preceded two observations");
                f.inventory_empty
            });
            if mode() == "empty_owner" {
                replace_owner();
            }
            let reply = match mode() {
                "empty_loss" => return Err(io::ErrorKind::BrokenPipe.into()),
                "empty_malformed" => "EMPTY extra",
                "empty_busy" if attempt <= 2 => "RESCAN reason=busy",
                "empty_busy" if attempt == 3 => "RESCAN reason=restart",
                "empty_invalid" => "RESCAN reason=unknown",
                "empty_blocked" => "HARD reason=blocked",
                "empty_hard" => "HARD",
                "empty_covered" => "COVERED",
                "empty_fork" | "empty_pending" => "RESCAN",
                "empty_retry" if attempt == 1 => "RESCAN",
                _ => "EMPTY",
            };
            return Ok(format!("CGFREEZER_SCOPE result={reply}"));
        }
        assert_eq!(limit, 700);
        let suffix = match mode() {
            "pair_extra" => " 24774 6750009 24775 6750010",
            _ if both() => " 24774 6750009",
            _ => "",
        };
        assert_eq!(
            cmd,
            format!("SCOPE_OBSERVER_EVENT 0 {P} {U} 41 {N} verify-supplement {B}{suffix}")
        );
        let n = F.with_borrow_mut(|f| {
            f.rpc += 1;
            f.rpc
        });
        assert!(n <= 2);
        if n == 2 && matches!(mode(),"supp_exit_rescan"|"supp_exit_late") {
            return Ok("CGFREEZER_SCOPE result=RESCAN".into());
        }
        if n == 2 && matches!(mode(), "supp_exit_loss" | "verify_second_loss" | "n03_verify_loss") {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        match mode() {
            "verify_loss" => Err(io::ErrorKind::BrokenPipe.into()),
            "verify_empty" => Ok("CGFREEZER_SCOPE result=EMPTY".into()),
            "verify_rescan" => Ok("CGFREEZER_SCOPE result=RESCAN".into()),
            "verify_invalidated" => Ok("CGFREEZER_SCOPE result=INVALIDATED".into()),
            "verify_covered" => Ok("CGFREEZER_SCOPE result=COVERED".into()),
            "verify_hard" => Ok("CGFREEZER_SCOPE result=HARD".into()),
            "verify_corrupt" => Ok("CGFREEZER_SCOPE result=VERIFIED extra".into()),
            _ => {
                if mode() == "owner_turnover" {
                    locked()?.sessions.get_mut(&41).unwrap().events = Default::default();
                }
                Ok("CGFREEZER_SCOPE result=VERIFIED".into())
            }
        }
    }
    mod refresh {
        use super::*;
        #[derive(Default)]
        pub struct Proof {
            pub members: Option<BTreeMap<i32, i64>>,
            pub turnover: BTreeMap<i32, i64>,
            pub publication: Option<(i32, i64)>,
        }
        pub(super) fn full(_: &mut State, user: i32, pkg: &str, _: &str, p: &mut Proof) -> Out {
            assert_eq!((user, pkg), (0, P));
            assert!(
                STATE.get().unwrap().try_lock().is_err(),
                "refresh without state ownership"
            );
            F.with_borrow_mut(|f| {
                f.refresh += 1;
                f.pass_scans = 0;
                assert!(f.refresh <= 15);
            });
            if mode() == "first_loss"
                || mode() == "n03_loss" && F.with_borrow(|f| f.refresh == 6)
                || (!prior()
                    && matches!(
                        mode(),
                        "second_loss" | "task_second_loss" | "turnover_loss" | "publication_loss"
                    ))
            {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if mode() == "first_partial" || (!prior() && mode() == "second_partial") {
                return Ok("CGROUP_FREEZE_PRIMARY_REFRESH_DONE ok=false\n".into());
            }
            // An uncommitted publication hint is never a member receipt.
            if mode().starts_with("publication_") && (prior() || mode() == "publication_final") {
                assert!(p.publication.is_none() && p.members.is_none() && p.turnover.is_empty());
                p.publication = Some(match mode() {
                    "publication_pid" => (1, B),
                    "publication_birth" => (N, 0),
                    _ => (N, B),
                });
                match mode() {
                    "publication_empty" => p.members = Some(BTreeMap::new()),
                    "publication_committed" => p.members = Some(members()),
                    "publication_mixed" => {
                        p.turnover.insert(Z, B);
                    }
                    _ => {}
                }
                return Ok("CGROUP_FREEZE_PRIMARY_INVENTORY_PENDING reason=publication\n".into());
            }
            // The first native pass has no member proof. Its tentative
            // inherited leaves must all retire before an independent retry.
            let stale = match mode() {
                "turnover_chain" => F.with_borrow(|f| f.refresh == 2),
                "turnover_final" => true,
                m => m.starts_with("turnover_") && prior(),
            };
            if stale {
                assert!(p.members.is_none() && p.turnover.is_empty());
                p.turnover = match mode() {
                    "turnover_bad_pid" => BTreeMap::from([(1, B)]),
                    "turnover_bad_birth" => BTreeMap::from([(N, 0)]),
                    "turnover_mixed" => BTreeMap::from([(N, B - 1), (Z, B + 1)]),
                    "turnover_exit" | "turnover_owner" | "turnover_live" | "turnover_unknown" => {
                        BTreeMap::from([(N, B)])
                    }
                    _ => BTreeMap::from([(Z, B)]),
                };
                if mode() == "turnover_conflict" {
                    p.members = Some(members());
                }
                return Ok(
                    "CGROUP_FREEZE_PRIMARY_INVENTORY_PENDING reason=unverified_inherited\n".into(),
                );
            }
            let mut map = members();
            if mode().starts_with("fork")
                && (prior() || matches!(mode(), "fork_pending" | "fork_during_pending"))
            {
                map.clear();
            }
            if mode() == "depart_reused" {
                map.insert(N, B);
            }
            if prior() && mode().starts_with("opaque_") {
                map.remove(&N);
            }
            if (prior() && matches!(mode(), "birth_change" | "pair_mixed_proof"))
                || mode() == "stale_persistent"
                || mode() == "pair_conflict" && F.with_borrow(|f| f.refresh % 2 == 1)
                || mode() == "pair_late" && F.with_borrow(|f| f.refresh < 4)
            {
                map.insert(N, B - 1);
            }
            p.members = Some(map);
            Ok("CGROUP_FREEZE_PRIMARY_REFRESH_DONE ok=true\n".into())
        }
    }
    mod events {
        use super::*;
        use std::process::Child;
        //PROD_OBSERVER
        impl Observer {
            fn hint(&self, pid: i32, birth: i64) {
                F.with_borrow_mut(|f| f.hints.push((pid, birth)));
            }
        }
        pub(super) fn postflight_owns_lock(_: &Session) {}
        fn uid_of(_: i32) -> i32 {
            U
        }
        fn cmdline(pid: i32) -> String {
            let n = F.with_borrow_mut(|f| {
                f.names += 1;
                f.names
            });
            if mode().starts_with("publication_") {
                assert_eq!(pid, N);
                assert!(
                    STATE.get().unwrap().try_lock().is_ok(),
                    "publication wait held state lock"
                );
                if mode() == "publication_owner" && n == 1 {
                    replace_owner();
                }
                if mode() == "publication_exit" {
                    return String::new();
                }
                if n < 3 {
                    return "<pre-initialized>".into();
                }
            }
            if mode() == "task_slow_rename" && F.with_borrow(|f| f.scans < 4)
                || matches!(mode(), "opaque_pending" | "task_pending") && n < 3
            {
                return "<pre-initialized>".into();
            }
            snapshot_package_target(pid, P, 0).unwrap().process
        }
        //PROD_AUTH
        fn fast(_: i32, _: &str, _: i32, pid: i32, kind: &str) -> Out {
            assert_eq!(pid, N);
            if mode().starts_with("depart_") || mode().starts_with("fork") {
                assert_eq!(kind, "death");
            }
            F.with_borrow_mut(|f| {
                f.fast += 1;
                assert_eq!(f.fast, 1, "event replayed");
            });
            Ok(match mode() {
                "fast_loss" => return Err(io::ErrorKind::BrokenPipe.into()),
                "fast_hard" => "HARD",
                "fast_invalid" => "other",
                "fast_covered" | "fork_pending" => "COVERED",
                "fast_target" => "TARGET",
                "fast_invalidated" | "depart_lingering" => "INVALIDATED",
                _ => "RESCAN",
            }
            .into())
        }
        fn absent(pid: i32) -> bool {
            if mode()=="supp_exit_late" && F.with_borrow(|f| f.rpc >= 2) {
                assert!(STATE.get().unwrap().try_lock().is_ok());
                F.with_borrow_mut(|f| f.waits += 1);
                if F.with_borrow(|f| f.waits <= 2) { return false; }
            }
            !members().contains_key(&pid)
        }
        fn send(
            user: i32,
            pkg: &str,
            uid: i32,
            pid: i32,
            op: &str,
            token: i32,
            birth: i64,
        ) -> &'static str {
            assert!(matches!(mode(), "publication_task" | "empty_busy"));
            assert_eq!(
                (user, pkg, uid, pid, op, token, birth),
                (0, P, U, -1, "refresh", 41, -1)
            );
            F.with_borrow_mut(|f| {
                f.fast += 1;
                assert_eq!(f.fast, 1);
            });
            "RESCAN"
        }
        fn owned(_: &State, _: i32, _: &str, _: i32) -> bool {
            mode().starts_with("task_")
                || mode().starts_with("publication_")
                || mode().starts_with("turnover_") && mode() != "turnover_chain"
                || mode().starts_with("fork")
                || mode() == "empty_fork"
                || mode() == "recycle_between"
                || mode().starts_with("depart_")
                || mode().starts_with("fast_")
                || mode().starts_with("hint_")
                || matches!(mode(), "opaque_pending" | "opaque_new" | "birth_change")
        }
        #[path = "VERDICT_PATH"]
        mod verdict;
        pub(super) fn dispatch(args: &[String]) -> Out {
            verdict::dispatch(args)
        }
    }
    pub fn check(m: &'static str, safe: bool, refresh: usize, rpc: usize) {
        F.replace(Fixture {
            mode: m,
            ..Default::default()
        });
        let opaque = m.starts_with("opaque") || m.starts_with("task_");
        let legacy = opaque || matches!(m, "hint_accounting" | "v1_parent" | "empty_v1");
        let mut st = State::default();
        st.sessions.insert(
            41,
            Session {
                token: 41,
                user: 0,
                pkg: P.into(),
                owner: if m == "restore_parent" {
                    "restore_app_scope"
                } else {
                    "backup_app_scope"
                }
                .into(),
                active: true,
                observed_uid: U,
                guard: true,
                submitted: !opaque,
                respawn: true,
                native_uid: !opaque,
                v1: legacy,
                v2: !legacy,
                bound_parent: m.starts_with("empty_paired_"),
                ..Default::default()
            },
        );
        *locked().unwrap() = st;
        let started = std::time::Instant::now();
        let args = if m == "empty_busy" {
            let mut other = locked().unwrap().sessions[&41].clone();
            other.token = 42;
            other.events = Default::default();
            other.pkg = "com.example.failed".into();
            locked().unwrap().sessions.insert(42, other);
            let failed = ["0","com.example.failed","10094","-1","subscription"].map(str::to_string);
            assert_eq!(events::dispatch(&failed).unwrap().lines().next(), Some("HARD"));
            java_mark(&mut locked().unwrap(), 0, "com.example.failed", "observer-event-subscription");
            assert_eq!(events::dispatch(&failed).unwrap(), "HARD");
            assert!(locked().unwrap().sessions[&42].observer_failed);
            assert!(!locked().unwrap().poisoned);
            ["0", P, "10094", "-1", "subscription"]
        } else if m.starts_with("task_") || m == "publication_task" {
            ["0", P, "10094", "-1", "task"]
        } else {
            let kind = match m {
                "hint_accounting" | "hint_accounting_v2" => "accounting",
                "hint_leaf" => "leaf",
                _ if m.starts_with("depart_")
                    || m.starts_with("fork")
                    || m.starts_with("n03_")
                    || m == "recycle_between" =>
                {
                    "death"
                }
                _ => "start-main",
            };
            ["0", P, "10094", "24773", kind]
        }
        .map(str::to_string);
        let result = events::dispatch(&args).unwrap();
        let kind = result.lines().next().unwrap();
        let counters = || F.with_borrow(|f| (f.refresh, f.scans, f.rpc, f.fast));
        println!("{m}: {kind} (full,scan,supplement,fast)={:?}", counters());
        assert_eq!(kind, if safe { "SAFE" } else { "HARD" }, "{m}: {result}");
        if m.starts_with("depart_") {
            let expected = match m {
                "depart_gone" => 0,
                "depart_lingering" => 4,
                _ => 1,
            };
            assert_eq!(F.with_borrow(|f| f.waits), expected);
        }
        if m.starts_with("hint_") {
            let hint = if m == "hint_start" { -i64::from(U) } else { 0 };
            F.with_borrow(|f| {
                assert_eq!(f.hints, [(N, hint)]);
                assert_eq!(f.prepared, usize::from(m == "hint_accounting"));
            });
        }
        if matches!(m, "task_pending" | "opaque_pending") {
            assert!(F.with_borrow(|f| f.names >= 3));
        }
        if m == "task_wrong_birth" {
            assert_eq!(F.with_borrow(|f| f.names), 0);
        }
        if m.starts_with("opaque") {
            assert!(result.contains("alivePids=22631,22649,22774,22832 outcome=ok"));
            assert!(result.contains("alivePids=22631,22649,22774,22832,24773 outcome=ok"));
            assert!(result.contains(if m == "opaque_pending" {
                "reason=unpublished finalPass=false"
            } else {
                "reason=membership finalPass=false"
            }));
        }
        let c = counters();
        assert_eq!((c.0, c.2), (refresh, rpc));
        let expected_empty = match m {
            "supp_exit_verified" | "supp_exit_rescan" | "supp_exit_late" => 1,
            "empty_busy" => 4,
            "empty_retry" => 2,
            "empty_pending" => 5,
            "empty_v1" => 0,
            "depart_gone" | "depart_wait" | "turnover_exit" | "publication_exit" => 1,
            "empty_paired_fallback" => 1,
            _ if m.starts_with("empty_paired_") => 0,
            _ if m.starts_with("empty_") => 1,
            _ => 0,
        };
        assert_eq!(F.with_borrow(|f| f.inventory_empty), expected_empty, "{m}");
        if m.starts_with("publication_") {
            assert!(result.contains("CGROUP_FREEZE_PRIMARY_INVENTORY_PENDING "));
            assert_eq!(
                c.1,
                if safe { 2 } else { 0 },
                "{m} discarded prior identity"
            );
            assert_eq!(c.3, 1, "never replay a callback");
            let names = F.with_borrow(|f| f.names);
            match m {
                "publication_ready" | "publication_task" | "publication_loss"
                | "publication_final" => assert!(names >= 3),
                "publication_owner" => assert!((1..=2).contains(&names)),
                "publication_exit" => assert_eq!(F.with_borrow(|f| f.waits), 1),
                _ => assert_eq!(names, 0),
            }
        }
        if m.starts_with("turnover_") {
            assert!(result.contains("CGROUP_FREEZE_PRIMARY_INVENTORY_PENDING "));
            if safe {
                assert!(result.contains("PROCESS_OBSERVER_INVENTORY_CHANGED "));
                assert!(result.contains("reason=birth_retired"));
            }
            let waits = usize::from(matches!(
                m,
                "turnover_exit"
                    | "turnover_owner"
                    | "turnover_live"
                    | "turnover_unknown"
                    | "turnover_mixed"
            ));
            assert_eq!(F.with_borrow(|f| f.waits), waits, "{m}");
            let scans = match m {
                "turnover_chain" => 4,
                _ if safe => 2,
                _ => 0,
            };
            assert_eq!(c.1, scans, "{m} must discard stale proof");
        }
        if m == "task_slow_rename" {
            assert_eq!(
                result.matches("reason=unpublished finalPass=false").count(),
                3
            );
            assert_eq!(c.1, 5);
            assert_eq!(F.with_borrow(|f| f.waits), 0);
        }
        if m.starts_with("n03_") {
            assert_eq!(c.3, 1);
            assert_eq!(c.1, if m == "n03_loss" { 5 } else { 7 });
            assert_eq!(result.matches("reason=unpublished ").count(), 3);
            assert_eq!(result.matches("reason=unowned_leaf ").count(), 2);
            assert!(result.contains(
                "reason=unowned_leaf finalPass=false generationChanged=true transaction=5"
            ));
            assert!(!result.contains("finalPass=true"));
            assert_eq!(result.matches("alivePids=24774 ").count(), 4);
            assert_eq!(
                result.matches("alivePids=24773 ").count(),
                if m == "n03_loss" { 1 } else { 2 }
            );
        }
        if m == "pair_conflict" {
            assert!(result.contains("finalPass=true generationChanged=true transaction=15"));
        }
        if matches!(m, "fork_during_refresh" | "recycle_between") {
            assert_eq!(
                c.1, 4,
                "discard both prior scans and prove the replacement twice"
            );
            assert_eq!(
                result.matches("reason=membership finalPass=false").count(),
                1
            );
        }
        assert!(!locked().unwrap().poisoned);
        assert_eq!(locked().unwrap().sessions[&41].observer_failed, !safe);
        if m == "empty_pending" {
            assert!(result.contains("transaction=5 backoffMs=0 finalPass=true"));
        }
        if m == "empty_busy" {
            assert_eq!(result.matches("reason=busy ").count(), 2);
            assert!(result.contains("reason=restart transaction=3 backoffMs=32"));
            assert!(started.elapsed() >= Duration::from_millis(56));
            assert_eq!(c.1,8);
        } else {
            assert_eq!(F.with_borrow(|f| f.marker), usize::from(!safe));
        }
        let paired = m.starts_with("empty_paired_");
        assert_eq!(F.with_borrow(|f| f.pairs), if paired { refresh } else { 0 });
        if safe {
            if paired && m != "empty_paired_fallback" {
                assert_eq!(c.1, 0);
                assert!(result.contains("paired=true"));
                assert!(result.contains("observations=2 idle=true"));
                if m == "empty_paired_removed" { assert!(result.contains("reason=removed")); }
                if m == "empty_paired_event" {
                    assert!(result.contains("reason=parent_event"));
                }
            } else {
                assert!(c.1 >= 2, "two independent scans required");
            }
            assert_eq!(
                result
                    .matches("PROCESS_OBSERVER_SUPPLEMENT_VERIFIED")
                    .count(),
                if m.starts_with("supp_exit_") { 1 } else { rpc }
            );
        }
        if !safe {
            assert_eq!(events::dispatch(&args).unwrap(), "HARD");
            assert_eq!(counters(), c, "replayed poisoned event");
        }
    }
}
use coordinator::check;
#[test]
fn opaque_or_new_birth() {
    for m in ["opaque_pending", "opaque_new", "birth_change"] {
        check(m, true, 2, 0)
    }
    check("stale_persistent", false, 5, 0);
    check("identity_turnover", false, 5, 0);
}
#[test]
fn pending_without_event_pid() {
    check("task_pending", true, 2, 0);
    check("task_wrong_birth", true, 2, 0);
    check("task_last", true, 5, 0);
    check("task_new_pending", true, 7, 0);
    check("task_slow_rename", true, 4, 0);
    check("task_unpublished", false, 5, 0);
    check("task_second_loss", false, 2, 0);
}
#[test]
fn verified_parent() {
    for m in ["main", "pair", "pair_extra", "pair_service"] {
        check(m, true, 2, 2)
    }
    check("pair_mixed_proof", true, 3, 2);
    check("pair_late", true, 5, 2);
}
#[test]
fn bad_parent_shape_or_scope() {
    check("pair_conflict", false, 15, 0);
    check("pair_unidentified", false, 5, 0);
    check("pair_bad_uid", false, 2, 0);
    for m in ["restore_parent", "v1_parent"] {
        check(m, false, 2, 0)
    }
}
#[test]
fn no_false_verification() {
    for m in [
        "verify_hard",
        "verify_invalidated",
        "verify_empty",
        "verify_rescan",
        "verify_covered",
        "verify_corrupt",
        "verify_loss",
        "owner_turnover",
        "pair_helper_turnover",
        "main_turnover",
    ] {
        check(m, false, 2, 1)
    }
}
#[test]
fn supplement_departure_discards_both_proofs() {
    check("supp_exit_verified", true, 3, 2);
    check("supp_exit_rescan", true, 3, 2);
    check("supp_exit_late", true, 3, 2);
    check("supp_exit_loss", false, 2, 2);
    check("supp_exit_final", false, 5, 2);
}
#[test]
fn failed_io_is_not_retried() {
    check("verify_second_loss", false, 2, 2);
    for m in ["fast_loss", "fast_hard", "fast_invalid"] {
        check(m, false, 0, 0)
    }
    for m in ["scan_error", "first_loss", "first_partial"] {
        check(m, false, 1, 0)
    }
    for m in ["second_loss", "second_partial"] {
        check(m, false, 2, 0)
    }
}

#[test]
fn departure_is_not_an_idle_receipt() {
    check("depart_gone", true, 1, 0);
    check("depart_wait", true, 2, 0);
    check("depart_owner", false, 1, 0);
    check("depart_reused", false, 5, 0);
    check("depart_lingering", false, 5, 0);
    check("fork", true, 2, 0);
    check("fork_owner", false, 2, 0);
    check("fork_loss", false, 2, 0);
    check("fork_pending", false, 5, 0);
    check("fork_during_refresh", true, 2, 0);
    check("fork_during_pending", false, 5, 0);
    check("recycle_between", true, 2, 0);
}
#[test]
fn paired_empty_requires_two_observations_and_the_same_owner() {
    check("empty_paired_ok", true, 1, 0);
    check("empty_paired_fallback", true, 1, 0);
    check("empty_paired_event", true, 2, 0);
    check("empty_paired_removed", true, 2, 0);
    for m in ["empty_paired_single", "empty_paired_malformed", "empty_paired_owner",
              "empty_paired_loss", "empty_paired_unknown"] {
        check(m, false, 1, 0);
    }
}
#[test]
fn empty_inventory_requires_a_matching_daemon_receipt() {
    check("empty_ok", true, 1, 0);
    check("empty_v1", true, 1, 0);
    check("empty_busy", true, 4, 0);
    check("empty_invalid", false, 1, 0);
    check("empty_blocked", false, 1, 0);
    check("empty_retry", true, 2, 0);
    check("empty_fork", true, 2, 0);
    check("empty_pending", false, 5, 0);
    for mode in [
        "empty_loss",
        "empty_malformed",
        "empty_hard",
        "empty_covered",
        "empty_owner",
    ] {
        check(mode, false, 1, 0);
    }
}
#[test]
fn late_generation_replacement_requires_two_fresh_supplement_receipts() {
    check("n03_replaced", true, 6, 2);
    check("n03_loss", false, 6, 0);
    check("n03_verify_loss", false, 6, 2);
}
#[test]
fn publication_requires_a_fresh_full_pass_without_conflicting_evidence() {
    for m in ["publication_ready", "publication_task", "publication_exit"] {
        check(m, true, 2, 0);
    }
    for m in [
        "publication_pid",
        "publication_birth",
        "publication_empty",
        "publication_committed",
        "publication_mixed",
        "publication_owner",
    ] {
        check(m, false, 1, 0);
    }
    check("publication_loss", false, 2, 0);
    check("publication_final", false, 5, 0);
}
#[test]
fn stale_inherited_members_require_confirmed_retirement_and_full_retry() {
    for mode in ["turnover_gone", "turnover_reused", "turnover_exit"] {
        check(mode, true, 2, 0);
    }
    for mode in [
        "turnover_live",
        "turnover_unknown",
        "turnover_owner",
        "turnover_mixed",
        "turnover_conflict",
        "turnover_bad_pid",
        "turnover_bad_birth",
    ] {
        check(mode, false, 1, 0);
    }
    check("turnover_loss", false, 2, 0);
    check("turnover_final", false, 5, 0);
    check("turnover_chain", true, 4, 2);
}
#[test]
fn hints_and_fast_status_still_require_two_observations() {
    for m in [
        "fast_target",
        "fast_covered",
        "fast_invalidated",
        "hint_start",
        "hint_accounting",
        "hint_leaf",
        "hint_accounting_v2",
    ] {
        check(m, true, 1, 0)
    }
}
'''
        run_host(fixture.replace('//PROD_OBSERVER', observer)
                 .replace('//PROD_STATE', state).replace('//PROD_AUTH', auth).replace('//JAVA_MARK', route)
                 .replace('VERDICT_PATH', (GUARD / 'coord_verdict.rs').as_posix()))

    def test_provider_event_wait(self):
        observer = (JAVA / 'ProcessObserverUtil.java').read_text(encoding='utf-8')
        start = observer.index('        private final Object providerSignal')
        end = observer.index('        void reconcileAfterGap', start)
        wait = observer[start:end].replace('android.os.SystemClock.elapsedRealtime()',
                                          '(System.nanoTime() / 1000000L)')
        harness = r'''
import java.util.concurrent.atomic.*;
class ProviderEvents {
    static final AtomicInteger GLOBAL_LOSS_GENERATION = new AtomicInteger();
    final int providerGeneration = GLOBAL_LOSS_GENERATION.get();
    final StopPolicy.ObserverQueue fifo = StopPolicy.ObserverQueue.acquire(0, "com.fixture");
    final AtomicBoolean deferredSubscription = new AtomicBoolean();
    int attempts;
    boolean idle;
    void enqueue(Runnable work) { work.run(); }
    boolean forwardPrimary(int pid, String event) {
        if (pid != -1 || !event.equals("subscription")) throw new AssertionError("wrong deferred event");
        attempts++;
        subscriptionChecked = idle;
        return true;
    }
    boolean closing;
    AtomicBoolean running = new AtomicBoolean(true), gapPending = new AtomicBoolean(false);
    AtomicInteger actions = new AtomicInteger(1), matches = new AtomicInteger(), nativeLogdMatches = new AtomicInteger();
    boolean nativeLogdEnabled, subscriptionChecked;
    NativeLogdObserver nativeLogdObserver;
    static class NativeLogdObserver {
        AtomicBoolean active = new AtomicBoolean(true), eventGap = new AtomicBoolean();
        AtomicInteger reconnects = new AtomicInteger();
    }
''' + wait + r'''
    public static void main(String[] args) throws Exception {
        ProviderEvents p = new ProviderEvents();
        p.subscriptionChecked = true;
        if (!p.awaitProvider(false,0,0,1)) throw new AssertionError();
        long start = System.nanoTime();
        if (!p.awaitProvider(true,0,0,1) || System.nanoTime()-start < 349000000L)
            throw new AssertionError("quiet window shortened");
        Thread event = new Thread(() -> {
            synchronized(p.providerSignal) {
                p.matches.incrementAndGet();
                p.signalProvider();
            }
        });
        synchronized(p.providerSignal) {
            event.start();
            if (p.awaitProvider(true,0,0,1)) throw new AssertionError("missed process");
        }
        event.join();
        p.nativeLogdEnabled = true;
        if (p.awaitProvider(true,1,0,1)) throw new AssertionError("missing reader");
        p.nativeLogdObserver = new NativeLogdObserver();
        p.nativeLogdObserver.eventGap.set(true);
        if (p.awaitProvider(true,1,0,1)) throw new AssertionError("gap");
        p.nativeLogdObserver.eventGap.set(false);
        p.subscriptionChecked = false;
        p.deferredSubscription.set(true);
        if (p.awaitProvider(false,1,0,1) || p.attempts != 1 || p.deferredSubscription.get())
            throw new AssertionError("unverified subscription");
        p.idle = true;
        if (p.awaitProvider(false,1,0,1) || p.attempts != 1)
            throw new AssertionError("attempted subscription replayed");
        p.deferredSubscription.set(true);
        if (!p.awaitProvider(false,1,0,1) || p.attempts != 2)
            throw new AssertionError("fresh subscription never checked");
        p.closing = true;
        if (p.awaitProvider(false,1,0,1)) throw new AssertionError("closing session");
        p.closing = false;
        GLOBAL_LOSS_GENERATION.incrementAndGet();
        if (p.awaitProvider(false,1,0,1)) throw new AssertionError("binder generation changed");
        p.fifo.release();
        ProviderEvents failed = new ProviderEvents();
        failed.subscriptionChecked = true;
        failed.fifo.hard();
        if (failed.awaitProvider(false,0,0,1)) throw new AssertionError("HARD session");
        failed.fifo.release();
    }
}
'''
        run_observer('ProviderEvents', harness)

    def test_observer_event_reply_never_replays_or_loses_hard_marker(self):
        src = (JAVA / 'GuardEvents.java').read_text(encoding='utf-8')
        methods = section(src, 'static void taintUnconfirmed(',
                          '    static boolean retireKilledRestoreMember(')
        run_observer('ObserverReplyBehavior', r'''
import java.io.File;
import java.util.*;
class ObserverReplyBehavior {
    static final File marker = new File(".cgroup_freezer_tainted");
    static class RunStateCleanup { static String scopedTmpDir() { return "."; } }
    static String response;
    static int requests, failures, prepared;
    static String request(Runnable prepare, String op, Object... args) {
        if (!"observerEvent".equals(op) ||
                !Arrays.equals(args, new Object[]{10, "com.fixture", 1010001, 7, "accounting"}))
            throw new AssertionError("unscoped observer event");
        requests++;
        prepare.run();
        if (response == null) throw new IllegalStateException("lost reply");
        return response;
    }
    static void markPrimaryIntegrityFailure(int user, String pkg, String reason) {
        if (user != 10 || !"com.fixture".equals(pkg) || !reason.equals("observer-event-accounting")
                || !marker.isFile()) throw new AssertionError("missing or misattributed HARD marker");
        failures++;
    }
''' + methods + r'''
    static void check(String raw, StopPolicy.ObserverReply expected, String... logs) {
        int before = requests, hardBefore = failures;
        response = raw;
        List<String> audit = new ArrayList<>();
        StopPolicy.ObserverReply reply = observerEvent(10, "com.fixture", 1010001, 7,
                "accounting", () -> prepared++, audit::add);
        if (reply != expected || requests != before + 1 || prepared != requests
                || !audit.equals(Arrays.asList(logs))
                || failures != hardBefore + (expected == StopPolicy.ObserverReply.HARD ? 1 : 0)
                || marker.isFile() != (failures > 0))
            throw new AssertionError("observer reply contract: " + raw);
    }
    public static void main(String[] args) {
        String ok = "PROCESS_OBSERVER_PRIMARY_CGROUP_REFRESH outcome=ok";
        String failed = "CGROUP_FREEZE_PRIMARY_REFRESH_RECEIPT ok=false";
        check("NOOP", StopPolicy.ObserverReply.NOOP);
        check("SAFE\n" + ok, StopPolicy.ObserverReply.SAFE, ok);
        check("HARD\n" + failed, StopPolicy.ObserverReply.HARD, failed);
        check("SAFE\n" + ok + "\nINVALID", StopPolicy.ObserverReply.HARD);
        check(null, StopPolicy.ObserverReply.HARD);
        check("NOOP", StopPolicy.ObserverReply.NOOP);
        check("SAFE", StopPolicy.ObserverReply.SAFE);
    }
}
''')

    def test_uid_only_death_keeps_backup_observer_fast_path(self):
        observer = (JAVA / 'ProcessObserverUtil.java').read_text(encoding='utf-8')
        start = observer.index('        void onProcessEvent(')
        end = observer.index('        private void markGapDuringBootstrap(', start)
        callback = observer[start:end].replace('android.os.SystemClock.elapsedRealtime()', '1L')
        routing = section((JAVA / 'GuardEvents.java').read_text(encoding='utf-8'),
                          '    static boolean fallbackBlocked(', '    static boolean isOwnedPidFrozen(')
        harness = r'''
import java.util.*;
import java.util.concurrent.atomic.*;

class ObserverIdentityBehavior {
    static class GuardEvents {
        static String route = "true";
        static int routeChecks;
        static StopPolicy.ObserverReply reply = StopPolicy.ObserverReply.SAFE;
        static List<String> sent = new ArrayList<>();
        static String call(String op, Object... args) {
            if (!"hasActivePrimaryAppScopeSession".equals(op)
                    || !Arrays.equals(args, new Object[]{0, "com.fixture", -1}))
                throw new AssertionError("wrong primary session route");
            routeChecks++;
            return route;
        }
''' + routing + r'''
        static StopPolicy.ObserverReply observerEvent(int user, String pkg, int uid, int pid,
                String event, Runnable prepare, java.util.function.Consumer<String> audit) {
            if (user != 0 || !pkg.equals("com.fixture") || uid != 10001 || prepare != null)
                throw new AssertionError("event identity");
            sent.add(pid + ":" + event);
            if (event.equals("subscription")) audit.accept("PROCESS_OBSERVER_SUBSCRIPTION idle=true");
            return reply;
        }
    }
    void signalProvider() {}
    final AtomicBoolean running = new AtomicBoolean(true);
    final AtomicInteger events = new AtomicInteger();
    final AtomicInteger matches = new AtomicInteger();
    final int targetUid = 10001, userId = 0;
    final String packageName = "com.fixture";
    String action = "cgroup-freeze";
    final StopPolicy.ObserverQueue fifo = StopPolicy.ObserverQueue.acquire(userId, packageName);
    final AtomicBoolean deferredSubscription = new AtomicBoolean();
    long firstProcessMatchMs;
    boolean callbacksReady = true, subscriptionChecked;
    int fallbackCalls, gapCount;

    int userIdFromUid(int uid) { return uid / 100000; }
    String readCmdline(int pid) {
        if (!"false".equals(GuardEvents.route)) throw new AssertionError("primary PID filtered in Java");
        return pid == 12 ? "other.app" : pid > 0 ? packageName : "";
    }
    boolean isProcessDiedCallback(String callback) { return "onProcessDied".equals(callback); }
    String sanitize(String text) { return text; }
    void logLine(String line) {}
    void markGapDuringBootstrap() { gapCount++; }

    void performAction(String callback, int pid, int uid, String processName) {
        if (pid != 11 || !"false".equals(GuardEvents.route)) throw new AssertionError("unsafe fallback");
        fallbackCalls++;
    }

    public static void main(String[] args) {
        ObserverIdentityBehavior observer = new ObserverIdentityBehavior();
        observer.onProcessEvent("onProcessDied", 7, 10002, "dead", "true", 4);
        observer.onProcessEvent("onProcessDied", 7, 110001, "dead", "true", 4);
        observer.onProcessEvent("onProcessDied", 0, 10001, "dead", "true", 4);
        observer.onProcessEvent("onProcessDied", -1, 10001, "dead", "true", 4);
        observer.onProcessEvent("onProcessDied", 7, 10001, "dead", "true", 4);
        observer.onProcessEvent("onForegroundActivitiesChanged", 8, 10001, "foreground", "true", 1);
        if (!GuardEvents.sent.equals(Arrays.asList("-1:gap", "-1:gap", "7:death", "8:refresh"))
                || observer.fallbackCalls != 0 || observer.fifo.failed())
            throw new AssertionError("UID-only death reached native fallback or disabled later PID events");
        observer.callbacksReady = false;
        observer.onProcessEvent("onProcessDied", 0, 10001, "dead", "true", 4);
        if (observer.gapCount != 1 || observer.fallbackCalls != 0 || GuardEvents.sent.size() != 4)
            throw new AssertionError("bootstrap reconciliation was lost");
        observer.callbacksReady = true;
        GuardEvents.route = "false";
        GuardEvents.reply = StopPolicy.ObserverReply.NOOP;
        for (int pid : new int[]{0, 11, 12})
            observer.onProcessEvent("onProcessDied", pid, 10001, "dead", "true", 4);
        if (observer.fallbackCalls != 1 || !GuardEvents.sent.subList(4, GuardEvents.sent.size())
                .equals(Arrays.asList("-1:gap", "11:death", "12:death")) || GuardEvents.routeChecks != 0)
            throw new AssertionError("non-primary identity checks or single IPC lost");
        for (String action : new String[]{"log", "monitor"}) {
            observer.action = action;
            if (observer.forwardPrimary(-1, "task")) throw new AssertionError("passive action forwarded");
        }
        if (GuardEvents.sent.size() != 7) throw new AssertionError("passive IPC");
        observer.action = "cgroup-freeze";
        if (GuardEvents.fallbackBlocked(0, "com.fixture")) throw new AssertionError();
        GuardEvents.route = "HARD";
        try {
            GuardEvents.fallbackBlocked(0, "com.fixture");
            throw new AssertionError("unconfirmed owner permitted");
        } catch (IllegalStateException expected) {}
        GuardEvents.route = "true";
        if (!GuardEvents.fallbackBlocked(0, "com.fixture")) throw new AssertionError("owner changed");
        GuardEvents.reply = StopPolicy.ObserverReply.SAFE;
        if (!observer.forwardPrimary(-1, "subscription") || !observer.subscriptionChecked)
            throw new AssertionError("missing primary idle receipt");
        GuardEvents.reply = StopPolicy.ObserverReply.NOOP;
        if (observer.forwardPrimary(-1, "subscription") || observer.subscriptionChecked || observer.fifo.failed())
            throw new AssertionError("NOOP is neither an idle proof nor a HARD failure");
        GuardEvents.reply = StopPolicy.ObserverReply.HARD;
        observer.onProcessEvent("onProcessDied", 10, 10001, "dead", "true", 4);
        GuardEvents.reply = StopPolicy.ObserverReply.NOOP;
        observer.onProcessEvent("onProcessDied", 11, 10001, "dead", "true", 4);
        if (!observer.fifo.failed() || observer.fallbackCalls != 1 || GuardEvents.sent.size() != 10
                || GuardEvents.routeChecks != 3)
            throw new AssertionError("HARD did not close the queue");
        observer.fifo.release();
    }
'''
        run_observer('ObserverIdentityBehavior', harness + callback + '\n}\n')

    def test_observer_noop_standalone_rechecks_owner_and_legacy_prepare(self):
        src = (JAVA / 'ProcessObserverUtil.java').read_text(encoding='utf-8')
        forward = section(src, '        private boolean forwardsEvents(', '        private void markGapDuringBootstrap(')
        forward = forward.replace('android.os.SystemClock.elapsedRealtime()', '1L')
        standalone = section(src, '        private void reconcileQueuedGap(', '        private String[] observerProbe(')
        accounting = section(src, '        private void observeAccountingPid(', '        private synchronized void prepareEmptyLeaf(')
        leaf = section(src, '        private void observe(int pid, FileObserver', '        private synchronized void removeLeaf(')
        run_observer('Standalone', r'''
import java.util.*;
import java.util.concurrent.atomic.*;

class Standalone {
    final java.util.concurrent.CountDownLatch scanned = new java.util.concurrent.CountDownLatch(1);
    final java.util.concurrent.CountDownLatch admitted = new java.util.concurrent.CountDownLatch(1);
    boolean race;
    static class GuardEvents {
        static int requests, ownerChecks;
        static boolean newlyOwned;
        static StopPolicy.ObserverReply reply = StopPolicy.ObserverReply.NOOP;
        static boolean fallbackBlocked(int user, String pkg) { ownerChecks++; return newlyOwned; }
        static StopPolicy.ObserverReply observerEvent(int u, String pkg, int uid, int pid, String event,
                Runnable prepare, java.util.function.Consumer<String> audit) {
            requests++;
            if (event.equals("accounting") != (prepare != null)) throw new AssertionError("incorrect preparation");
            if (prepare != null && reply == StopPolicy.ObserverReply.SAFE) prepare.run();
            if (event.equals("subscription")) audit.accept("PROCESS_OBSERVER_SUBSCRIPTION idle=true");
            return reply;
        }
    }
    static class FileObserver {}
    static class PidInfo {}
    static class TopSnapshot { String packageName; }
    static class GuardResult {
        boolean finalAlive, skipped;
        List<String> lines = Collections.emptyList();
    }
    final Standalone session = this;
    final Map<Integer, FileObserver> leafEvents = new HashMap<>();
    final StopPolicy.ObserverQueue fifo = StopPolicy.ObserverQueue.acquire(0, "com.fixture");
    final AtomicBoolean running = new AtomicBoolean(true), deferredSubscription = new AtomicBoolean();
    final AtomicInteger actions = new AtomicInteger();
    final String packageName = "com.fixture";
    final int userId = 0, token = 42, targetUid = 10001, ACTION_DEBOUNCE_MS = 900;
    long lastFinalOkMs;
    boolean preferFreeze, closed, subscriptionChecked, callbacksReady = true;
    String action = "guard-stop";
    int standalone, prepared;
    List<PidInfo> inventory = Collections.emptyList();
    void prepareEmptyLeaf(int pid) { if (pid != 77) throw new AssertionError(); prepared++; }
    void logLine(String s) {}
    void markGapDuringBootstrap() { throw new AssertionError("unexpected bootstrap"); }
    void signalProvider() {}
    String sanitize(String s) { return s; }
    String pidCsv(List<PidInfo> live) { return ""; }
    boolean audioBlocksPrimarySafe(int u, String pkg) { return false; }
    boolean candidateNeedsCoverage(String pkg, int uid, int pid) { return true; }
    String[] observerProbe(int pid, List<PidInfo> live) { throw new AssertionError(); }
    TopSnapshot findTopApp(int user) { return null; }
    List<PidInfo> findAliveProcesses(int user, String pkg) {
        if (race) {
            scanned.countDown();
            try {
                if (!admitted.await(3, java.util.concurrent.TimeUnit.SECONDS)) throw new AssertionError("blocked scan");
            } catch (InterruptedException e) { throw new AssertionError(e); }
        }
        return inventory;
    }
    GuardResult runGuardStop(Object... args) { standalone++; return new GuardResult(); }
''' + forward + standalone + accounting + leaf + r'''
    public static void main(String[] args) throws Exception {
        Standalone s = new Standalone();
        s.reconcileQueuedGap("subscription-ready");
        if (s.subscriptionChecked || !s.deferredSubscription.get() || GuardEvents.requests != 1)
            throw new AssertionError("NOOP admitted");
        s.inventory = Collections.singletonList(new PidInfo());
        s.reconcileQueuedGap("disconnect");
        if (s.standalone != 1 || GuardEvents.requests != 2 || GuardEvents.ownerChecks != 1)
            throw new AssertionError("NOOP re-probed or not delivered");
        s.race = true;
        s.fifo.submit(() -> s.reconcileQueuedGap("disconnect"), () -> {});
        if (!s.scanned.await(3, java.util.concurrent.TimeUnit.SECONDS)
                || GuardEvents.requests != 3 || GuardEvents.ownerChecks != 1)
            throw new AssertionError("expected NOOP before ownership changes");
        GuardEvents.newlyOwned = true;
        s.admitted.countDown();
        if (!s.fifo.awaitReady(3000)) throw new AssertionError("observer stalled");
        s.race = false;
        if (s.standalone != 1 || GuardEvents.requests != 3 || GuardEvents.ownerChecks != 2)
            throw new AssertionError("new scope unprotected");
        GuardEvents.newlyOwned = false;
        s.action = StopPolicy.ROLE_FREEZE;
        s.reconcileQueuedGap("disconnect");
        if (s.standalone != 1 || GuardEvents.requests != 4 || GuardEvents.ownerChecks != 2)
            throw new AssertionError("role fallback");
        s.observeAccountingPid(77);
        if (s.prepared != 0) throw new AssertionError("preparation before owner");
        GuardEvents.reply = StopPolicy.ObserverReply.SAFE;
        s.reconcileQueuedGap("subscription-ready");
        if (!s.subscriptionChecked || s.deferredSubscription.get()) throw new AssertionError("missing attestation");
        FileObserver current = new FileObserver();
        s.leafEvents.put(77, current);
        s.observe(77, new FileObserver());
        s.observe(77, current);
        s.observeAccountingPid(77);
        s.closed = true;
        s.observeAccountingPid(77);
        s.observe(77, current);
        if (GuardEvents.requests != 8 || GuardEvents.ownerChecks != 2 || s.prepared != 1 || s.standalone != 1)
            throw new AssertionError("wrong accounting or leaf IPC");
        s.fifo.release();
    }
}
''')

    def test_logd_reader_and_binder_stay_async_while_package_fifo_is_busy(self):
        observer = (JAVA / 'ProcessObserverUtil.java').read_text(encoding='utf-8')
        dispatch = section(observer, '    private static WatchSession[] sessionsSnapshot(',
                           '    private static final class TaskFrame')
        enqueue = section(observer, '        private final Object inbox', '        WatchSession(int userId,')
        logd = section(observer, '        private void dispatchLogdLine(', '        final Object transportLock')
        gap = section(observer, '        void reconcileAfterGap(', '        private void reconcileQueuedGap(')
        # The reader must accept bound events immediately while a start is in
        # flight. Work for the same package now runs in arrival order, including
        # events coming from Binder and task-stack callbacks.
        run_observer('ObserverDispatchBehavior', r'''
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;
class ObserverDispatchBehavior {
    static final StopPolicy.DeathEvents STOP_DEATHS = new StopPolicy.DeathEvents();
    static final AtomicInteger GLOBAL_PROCESS_EVENTS = new AtomicInteger(), GLOBAL_TASK_EVENTS = new AtomicInteger();
    static final Map<Integer,WatchSession> SESSIONS = new ConcurrentHashMap<>();
    static final CountDownLatch hard = new CountDownLatch(1);
    static final Thread reader = Thread.currentThread();
    static class GuardEvents {
        static void observerUnconfirmed(int user, String pkg, String reason) {
            if (user == 0 && pkg.equals("com.fixture") && reason.equals("observer-queue-failed")) hard.countDown();
        }
    }
    static class TaskFrame {
        TaskFrame(WatchSession[] sessions) {}
        void fallback(WatchSession s, String callback, int code) { throw new AssertionError("standalone action"); }
    }
''' + dispatch + r'''
    static class WatchSession {
        final int userId = 0, targetUid = 10001;
        final String packageName = "com.fixture";
        final AtomicBoolean running = new AtomicBoolean(true);
        final AtomicInteger taskEvents = new AtomicInteger();
        final StopPolicy.ObserverQueue fifo = StopPolicy.ObserverQueue.acquire(userId, packageName);
        final CountDownLatch entered = new CountDownLatch(1), release = new CountDownLatch(1);
        final List<String> calls = new CopyOnWriteArrayList<>();
        void signalProvider() {}
        void record(String event) {
            if (Thread.currentThread() == reader) throw new AssertionError("synchronous handler");
            calls.add(event);
        }
        boolean forwardPrimary(int pid, String event) { record(pid + ":" + event); return true; }
        void onProcessEvent(String cb, int pid, int uid, String key, String value, int code) {
            record(pid + ":" + cb);
        }
        void reconcileQueuedGap(String reason) { record(reason); }
        void onNativeLogdLine(String line) {
            String type = valueOfLineKey(line, "type");
            if ("broken".equals(type)) throw new IllegalStateException("worker failed");
            record(type);
            if (!"am_proc_start".equals(type)) return;
            entered.countDown();
            try {
                if (!release.await(5, TimeUnit.SECONDS)) throw new AssertionError("blocked reader");
            } catch (InterruptedException e) { throw new AssertionError(e); }
        }
''' + enqueue + gap + r'''
    }
    final WatchSession session = new WatchSession();
    final AtomicBoolean active = new AtomicBoolean(true);
    static String valueOfLineKey(String line, String key) {
        for (String field : line.split(" ")) if (field.startsWith(key + "=")) return field.substring(key.length()+1);
        return "";
    }
    int parsePositiveInt(String text, int fallback) { return text.isEmpty() ? fallback : Integer.parseInt(text); }
''' + logd + r'''
    public static void main(String[] args) throws Exception {
        ObserverDispatchBehavior source = new ObserverDispatchBehavior();
        WatchSession s = source.session;
        SESSIONS.put(1, s);
        String prefix = "CGFREEZER_LOGD_EVENT pid=7 type=";
        try (StopPolicy.DeathEvents.Waiter death = STOP_DEATHS.watch(s.targetUid, 7)) {
            source.dispatchLogdLine(prefix + "am_proc_start");
            if (!s.entered.await(2, TimeUnit.SECONDS)) throw new AssertionError("start not dispatched");
            dispatchProcessEvent("onProcessDied", 9, 10002, "dead", "true", 4);
            dispatchProcessEvent("onProcessDied", 8, s.targetUid, "dead", "true", 4);
            source.dispatchLogdLine(prefix + "am_proc_bound");
            for (int i = 0; i < 300; i++) dispatchTaskStackEvent("onTaskStackChanged", 2);
            if (s.taskEvents.get() != 300 || GLOBAL_TASK_EVENTS.get() != 300 || s.fifo.failed())
                throw new AssertionError("task queue did not merge adjacent hints");
            source.dispatchLogdLine(prefix + "am_proc_died");
            source.dispatchLogdLine("CGFREEZER_LOGD_DISCONNECTED type=disconnect");
            if (death.snapshot() != 2 || !source.eventGap.get() || s.fifo.ready()
                    || !s.calls.equals(Arrays.asList("am_proc_start")))
                throw new AssertionError("lost wakeup, gap or serialization");
            s.release.countDown();
            if (!s.fifo.awaitReady(2000) || !s.calls.equals(Arrays.asList("am_proc_start",
                    "8:onProcessDied", "am_proc_bound", "-1:task", "am_proc_died",
                    "logd-disconnected", "disconnect")))
                throw new AssertionError("callback order: " + s.calls);
            source.dispatchLogdLine(prefix + "broken");
            if (!hard.await(2, TimeUnit.SECONDS) || !s.fifo.failed())
                throw new AssertionError("callback failure did not fail closed");
            source.dispatchLogdLine(prefix + "am_proc_bound");
            if (s.fifo.awaitReady(80) || s.calls.size() != 7) throw new AssertionError("reopened HARD queue");
        } finally {
            s.release.countDown();
            s.fifo.release();
        }
    }
}
''')

class ObserverPolicyTest(unittest.TestCase):
    def test_observer_freeze_retry_and_kill_policy(self):
        # Only Binder I/O and the owned-start boundary are doubled. The native
        # policy must retain a token even when observation after freeze fails.
        # Exercise the real start admission checks, stopping before any device I/O.
        admission = section(source("coordinator"), "fn start(\n", "    let clock = Instant::now();")
        admission += 'panic!("unexpected device I/O after observer collision pid={pid} timeout={timeout} protect={protect} respawn={respawn}") }\n'
        run_host(common().replace("pub struct Observer;", "pub struct Observer;pub(super) use super::events_fixture::owned;") + admission + module("policy") + r'''
thread_local!{
    static LOG:std::cell::RefCell<Vec<String>>=Default::default();
    static MODE:std::cell::Cell<&'static str>=std::cell::Cell::new("");
}
fn note(s:&str){LOG.with_borrow_mut(|v|v.push(s.into()));}
fn mode()->&'static str{MODE.with(|v|v.get())}
fn dex(op:&str,args:&[&str])->Out{
    if op=="audio"{return Ok((mode()=="audio").to_string());}
    assert_eq!(op,"observerFacts");
    assert!(STATE.get().is_none_or(|s|s.try_lock().is_ok()));
    note(args[0]);
    match args[0]{
        "snapshot" if mode()=="lost"=>Err(invalid()),
        "snapshot"=>Ok("false\t\ntop\nverify".into()),
        "coverage"=>Ok(if mode()=="gone"{"none"}else{"8"}.into()),
        "force"=>Ok((mode()!="force-failed").to_string()),
        _=>panic!()
    }
}
mod events_fixture{
    use super::*;
    pub(crate) fn owned(_: &State,_:i32,_:&str,p:i32)->bool{assert_eq!(p,8);mode()=="covered"}
}
mod actions{
    use super::*;
    pub(super) fn kill(_: &mut State,_:i32,_:&str,pid:i32,ms:i32,_:&str)->Out{
        assert_eq!((pid,ms),(-1,700));note("kill");Ok((mode()!="kill-failed").to_string())
    }
    pub(super) fn kill_ok(raw:&str)->bool{raw=="true"}
}
mod observer{
    use super::*;
    pub(super) fn start_guard(_: &mut State,id:i32,u:i32,pkg:&str,pid:i32,ms:i32,_:&str)->Out{
        assert_eq!((id,u,pkg,ms),(2,0,"example.app",1500));
        note(&format!("start{pid}"));
        let (status,token,reason)=match mode(){
            "uncertain"=>("failed",-1,"native_freeze_uncertain"),
            "rollback"=>("failed",47,"rollback_pending"),
            "lost"=>("ok",47,"ok"),
            "retry" if pid==-1=>("ok",48,"ok"),
            _=>("skipped",-1,"no_alive_pid"),
        };
        let mut r=result("cgroup-start",status=="ok",token,[0,0,0,0,-1],None,None);
        if status=="skipped"{r=r.replace("\tfailed\t1\t","\tskipped\t0\t");}
        Ok(format!("CGROUP_FREEZE_START_DONE reason={reason}\n{r}"))
    }
}
#[test]
fn observer_policy(){
    for (mode,header,steps) in [
        ("uncertain","-1\ttrue\tfalse","start7"),("rollback","47\ttrue\tfalse","start7"),
        ("lost","47\ttrue\tfalse","start7 snapshot"),
        ("gone","-1\tfalse\ttrue","start7 coverage"),("covered","-1\tfalse\ttrue","start7 coverage"),
        ("retry","48\tfalse\tfalse","start7 coverage start-1 snapshot"),
        ("fallback","-1\tfalse\tfalse","start7 coverage start-1 coverage force kill snapshot"),
        ("force-failed","-1\ttrue\tfalse","start7 coverage start-1 coverage force kill snapshot"),
        ("kill-failed","-1\ttrue\tfalse","start7 coverage start-1 coverage force kill snapshot"),
        ("audio","-1\ttrue\tfalse","start7 coverage start-1 coverage")
    ]{
        LOG.with_borrow_mut(|log|log.clear());MODE.with(|v|v.set(mode));
        let args="2 0 example.app 10001 guard-stop onProcessDied 7 8 false true live";
        let raw=policy::run(&args.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).unwrap();
        assert_eq!(raw.lines().next(),Some(header),"{raw}");
        LOG.with_borrow(|log|assert_eq!(log.join(" "),steps,"{mode}"));
    }
}
''')

    def test_default_stop_and_explicit_respawn_guard(self):
        observer = (JAVA / 'ProcessObserverUtil.java').read_text(encoding='utf-8')
        controller = (ROOT / 'rust/src/runtime/controller.rs').read_text(encoding='utf-8')
        guard = (ROOT / 'rust/src/guard/guard_orchestrator.rs').read_text(encoding='utf-8')
        policy = section(guard, 'impl Policy {', '#[test]')
        self.assertIn('acquire(job,self.pkg,self.label,"app",stage,kind)', ''.join(guard.split()).replace(',)', ')'))
        self.assertIn('else { "guard-stop" }.into()', policy)
        self.assertIn('if batch && restore { "guard-stop:nologd" }', policy)
        self.assertIn('if !restore && guard_policy::freezer_enabled(freezer)', policy)
        self.assertIn('return "cgroup-freeze".into()', policy)
        self.assertIn('if !batch && guard_policy::selected_role(', policy)
        self.assertIn('return "role-freeze".into()', policy)
        self.assertNotIn('"guard-stop-restricted"', policy)
        self.assertNotIn('"guard-stop-appops"', policy)
        self.assertIn('GuardEvents.call("observerAction",', observer)
        policy_body = section(observer, "private static GuardResult runGuardStopTracked(", "static String guardActionFacts(")
        self.assertNotIn("GuardEvents.start(", policy_body)
        self.assertNotIn("GuardEvents.killPackage(", policy_body)
        self.assertIn('"respawn-guard")?', ''.join(guard.split()).replace(',)', ')'))
        self.assertIn('ifwriter{"protect-writes"}else{"respawn-guard"}', ''.join(guard.split()).replace(',)', ')'))
        self.assertNotIn('startIntegratedWakeBlockIfNeeded', observer)
        self.assertNotRegex(observer, r'AppWakeBlockUtil\.(?:start|hold)\(')
        self.assertNotRegex((JAVA / 'HiddenApiUtil.java').read_text(encoding='utf-8'), r'appWakeBlock(?:Start|Hold)')
        self.assertNotIn('_action="guard-stop-restricted"', controller)
        self.assertNotIn('_action="guard-stop-appops"', controller)
        self.assertIn('AppWakeBlockUtil.restorePersistedObserverToken(', observer)


class FreezeSchedulingTest(unittest.TestCase):
    def test_short_rename_never_retires_birth_watch(self):
        reader = (ROOT / "rust/src/runtime/task_rename_events.rs").read_text(encoding="utf-8")
        hint = reader.split('writeln!(out, "CGFREEZER_RENAME_CANDIDATE ', 1)[1].split("return Ok(())", 1)[0]
        self.assertIn("subscribe(&mut pending, switch, pid, birth, uid)", hint)
        self.assertNotRegex(hint, r"\.push\(|retired\s*=")
        self.assertIn("verified.push((pid, identity.start_time))", reader)
        self.assertRegex(reader, r"if verified\.contains\(&\(pid,\s*birth\)\)\s*\{\s*p\.state\s*=\s*WatchState::Delivered")


    def test_only_guard_startup_sets_own_nice(self):
        rust = ROOT / "rust/src"
        for path in (rust / "bin/cgfreezer.rs", rust / "runtime/task_rename_events.rs",
                     rust / "storage/backup_uid_scope.rs", rust / "guard/cgroup_lease.rs",
                     GUARD / "coordinator.rs", *GUARD.glob("coord_*.rs"), JAVA / "GuardEvents.java", JAVA / "ProcessObserverUtil.java"):
            with self.subTest(source=path.name):
                source = path.read_text(encoding="utf-8")
                # v1719 permits exactly one best-effort syscall, used only
                # by the two daemon startup paths. All observers stay unmodified.
                if path.name == "cgfreezer.rs":
                    call = "let _ = libc::setpriority(libc::PRIO_PROCESS, 0, -10);"
                    body = section(source, "fn prioritize_guard()", "fn cmd_daemon(")
                    self.assertIn(call, body)
                    self.assertEqual(source.count(call), 1)
                    self.assertRegex(source, r"fn cmd_daemon\([^\n]+\{\s*prioritize_guard\(\);")
                    source = source.replace(call, "", 1).replace("fn prioritize_guard()", "", 1)
                if path.name == "coord_service.rs":
                    self.assertIn("let child = start_cg()?;\n    crate::cgfreezer::prioritize_guard();", source)
                self.assertEqual(source.count("prioritize_guard("),
                                 int(path.name in ("cgfreezer.rs", "coord_service.rs")))
                self.assertNotRegex(source,
                    r"\b(?:setpriority|sched_set(?:affinity|scheduler|attr|param)|nice|"
                    r"setThreadPriority|setPriority)\s*\(|\b(?:renice|taskset)\b")


if __name__ == '__main__':
    unittest.main()
