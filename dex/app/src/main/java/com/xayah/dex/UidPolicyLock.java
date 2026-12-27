package com.xayah.dex;

import java.io.*;
import java.nio.channels.*;
import java.nio.file.*;
import java.nio.file.attribute.PosixFilePermissions;
import java.util.*;

/** Serializes network-policy snapshots/mutations across root daemon processes. */
final class UidPolicyLock implements AutoCloseable {
    private final List<FileChannel> channels;
    private UidPolicyLock(List<FileChannel> channels) { this.channels=channels; }
    static UidPolicyLock acquire(int uid) throws Exception {
        if (uid < 0 || android.os.Process.myUid()!=0) throw new IOException("uid policy lock requires root/valid uid");
        List<FileChannel> channels=new ArrayList<>();
        try {
            File root=directory(new File(GuardLifecycle.hostFiles("/.speedbackup")),0711,true);
            File base=directory(new File(root,"tmp"),0700,true);
            File dir=directory(new File(base,".uid_policy_locks"),0700,true);
            acquireFile(dir,uid,channels);
            // Compatibility for live jobs only; never create either legacy directory.
            // Arbitrary old binaries started after offline retirement are unsupported.
            File oldRoot=new File(GuardLifecycle.hostFiles("/.speedbackup_tmp"));
            if (exists(oldRoot)) {
                directory(oldRoot,0700,false);
                File oldDir=new File(oldRoot,".uid_policy_locks");
                if (exists(oldDir)) acquireFile(directory(oldDir,0700,false),uid,channels);
            }
            return new UidPolicyLock(channels);
        } catch(Exception e) {
            for(FileChannel ch:channels)try{ch.close();}catch(Exception close){e.addSuppressed(close);}
            throw e;
        }
    }
    private static boolean exists(File file)throws Exception {
        return statIfPresent(file)!=null;
    }
    private static android.system.StructStat statIfPresent(File file)throws Exception {
        try {return android.system.Os.lstat(file.getPath());}
        catch(android.system.ErrnoException e) {
            if(e.errno==android.system.OsConstants.ENOENT)return null;
            throw e;
        }
    }
    private static void acquireFile(File dir,int uid,List<FileChannel> channels)throws Exception {
        Set<OpenOption> options=new HashSet<>(Arrays.asList(StandardOpenOption.CREATE,StandardOpenOption.READ,StandardOpenOption.WRITE,LinkOption.NOFOLLOW_LINKS));
        File file=new File(dir,"uid-"+uid+".lock");
        FileChannel ch=FileChannel.open(file.toPath(),options,PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rw-------")));
        channels.add(ch);
        android.system.StructStat stat=android.system.Os.lstat(file.getPath());
        if(!android.system.OsConstants.S_ISREG(stat.st_mode)||stat.st_uid!=0||stat.st_nlink!=1||(stat.st_mode&07777)!=0600)
            throw new IOException("unsafe uid policy lock");
        if(ch.tryLock()==null)throw new IOException("uid policy transaction busy");
    }
    private static File directory(File dir,int mode,boolean create)throws Exception {
        android.system.StructStat stat=statIfPresent(dir);
        if(stat==null) {
            if(!create)throw new IOException("missing uid policy directory");
            String permissions=mode==0711?"rwx--x--x":"rwx------";
            try {Files.createDirectory(dir.toPath(),PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString(permissions)));}
            catch(FileAlreadyExistsException ignored){}
            stat=android.system.Os.lstat(dir.getPath());
        }
        if(!(dir.isAbsolute() && GuardLifecycle.hostIdentity(dir))||!android.system.OsConstants.S_ISDIR(stat.st_mode)||stat.st_uid!=0||(stat.st_mode&07777)!=mode)
            throw new IOException("unsafe uid policy directory");
        return dir;
    }
    private static void sameDirectory(File dir,android.system.StructStat old)throws Exception {
        android.system.StructStat now=android.system.Os.lstat(dir.getPath());
        if(!android.system.OsConstants.S_ISDIR(now.st_mode)||old.st_dev!=now.st_dev
                ||old.st_ino!=now.st_ino||old.st_uid!=now.st_uid||old.st_mode!=now.st_mode)
            throw new IOException("uid state directory replaced");
    }
    private static File[] entries(File dir,android.system.StructStat st)throws Exception {
        File[] rows=dir.listFiles();
        if(rows==null)throw new IOException("uid state unavailable");
        for(File row:rows) {
            if(!row.getName().endsWith(".properties"))continue;
            android.system.StructStat file=android.system.Os.lstat(row.getPath());
            if(!android.system.OsConstants.S_ISREG(file.st_mode) || file.st_uid!=0 || file.st_nlink!=1)
                throw new IOException("unsafe uid state file");
        }
        sameDirectory(dir,st);
        return rows;
    }
    // Distinguish an unsafe or unreadable journal from a missing one. The
    // standalone CLI and root daemon both turn this into an explicit failure.
    static final class StateUnavailable extends IllegalStateException {
        StateUnavailable(Exception reason) { super("uid state unavailable", reason); }
    }
    // Recovery is scoped to one owner. A query never creates an empty journal.
    static File[] currentStateFiles(File dir) {
        try {
            android.system.StructStat st=statIfPresent(dir);
            if(!dir.isAbsolute() || !GuardLifecycle.hostIdentity(dir))
                throw new IOException("unsafe uid state path");
            if(st==null)return new File[0];
            if(!android.system.OsConstants.S_ISDIR(st.st_mode))
                throw new IOException("unsafe uid state type");
            return entries(dir,st);
        } catch(Exception failure) {
            throw new StateUnavailable(failure);
        }
    }
    private static void collect(File dir,android.system.StructStat st,List<File> files)throws Exception {
        File[] rows=entries(dir,st);
        Collections.addAll(files,rows);
    }
    // Fresh scan under the caller's UID locks. The managed, legacy and public
    // roots give us read access only, never permission to retire a run.
    static List<File> pendingStateFiles(File current)throws Exception {
        List<File> files=new ArrayList<>();
        android.system.StructStat before=current==null?null:statIfPresent(current);
        String active=current==null?null:GuardLifecycle.verifiedHostPath(current);
        if(current!=null && (!current.isAbsolute() || active==null
                || (before!=null && !android.system.OsConstants.S_ISDIR(before.st_mode))))
            throw new IOException("unsafe current uid state");
        for(String base:new String[]{GuardLifecycle.hostFiles("/.r/t"),
                GuardLifecycle.hostFiles("/.speedbackup_tmp"),"/data/local/tmp"}) {
            File parent=new File(base);
            android.system.StructStat root=statIfPresent(parent);
            if(root==null)continue;
            String verified=GuardLifecycle.verifiedHostPath(parent);
            if(verified==null||!android.system.OsConstants.S_ISDIR(root.st_mode))
                throw new IOException("unsafe uid ownership root");
            File[] runs=parent.listFiles((d,n)->n.startsWith(".run_"));
            if(runs==null)throw new IOException("uid ownership directory unavailable");
            for(File run:runs){
                android.system.StructStat stat=android.system.Os.lstat(run.getPath());
                if(!android.system.OsConstants.S_ISDIR(stat.st_mode)||stat.st_uid!=0||(stat.st_mode&0077)!=0)continue;
                File states=new File(run,".speedbackup_uid_netblock_state");
                android.system.StructStat stateStat=statIfPresent(states);
                if(stateStat!=null) {
                    if(!android.system.OsConstants.S_ISDIR(stateStat.st_mode))throw new IOException("unsafe uid state type");
                    // The parent is canonical and both single components are checked
                    // without following links. Revalidate both inodes after enumeration.
                    String path=verified+File.separator+run.getName()+File.separator+states.getName();
                    if(!path.equals(active))collect(states,stateStat,files);
                    else if(before==null || before.st_dev!=stateStat.st_dev || before.st_ino!=stateStat.st_ino)
                        throw new IOException("uid state changed during scan");
                }
                sameDirectory(run,stat);
            }
            sameDirectory(parent,root);
            if(!verified.equals(GuardLifecycle.verifiedHostPath(parent)))throw new IOException("uid root changed");
        }
        if(current!=null){
            if(before!=null)collect(current,before,files);
            else if(statIfPresent(current)!=null)throw new IOException("uid state appeared during scan");
            if(!active.equals(GuardLifecycle.verifiedHostPath(current)))throw new IOException("uid state changed");
        }
        return files;
    }
    public void close()throws IOException {
        IOException failure=null;
        for(FileChannel ch:channels)try{ch.close();}catch(IOException e){
            if(failure==null)failure=e;else failure.addSuppressed(e);
        }
        if(failure!=null)throw failure;
        // Never unlink the lock inode: another process may already have it open.
    }
}
