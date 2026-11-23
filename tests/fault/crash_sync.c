/* macOS fault injection for tests/sync.rs: while the file named by RIFT_FAULT_MARKER
   exists, the process ends with status 77 just before its Nth change to a file under
   `.rift`, where N is RIFT_FAULT_CRASH_AT: a write, a truncation, or a flush (fsync,
   F_FULLFSYNC, F_BARRIERFSYNC). Without RIFT_FAULT_CRASH_AT nothing happens, so the
   test that starts the child is not ended itself. Build:
   cc -dynamiclib -o target/crash_sync.dylib tests/fault/crash_sync.c */
#include <fcntl.h>
#include <unistd.h>
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>
static int changes;
static void step(int fd) {
 const char *marker=getenv("RIFT_FAULT_MARKER"); const char *at=getenv("RIFT_FAULT_CRASH_AT");
 char path[4096]="";
 if(!marker || !at || access(marker,F_OK)!=0) return;
 if(fcntl(fd,F_GETPATH,path)!=0 || !strstr(path,"/.rift/")) return;
 if(++changes==atoi(at)) _exit(77);
}
static int fault_fcntl(int fd,int cmd,...) {
 if(cmd==F_FULLFSYNC || cmd==F_BARRIERFSYNC) { step(fd); return fcntl(fd,cmd); }
 if(cmd==F_GETFL || cmd==F_GETFD) return fcntl(fd,cmd);
 va_list args; va_start(args,cmd); void *arg=va_arg(args,void *); va_end(args); return fcntl(fd,cmd,arg);
}
static ssize_t fault_write(int fd,const void *buf,size_t n) { step(fd); return write(fd,buf,n); }
static int fault_ftruncate(int fd,off_t len) { step(fd); return ftruncate(fd,len); }
static int fault_fsync(int fd) { step(fd); return fsync(fd); }
#define INTERPOSE(new,old) __attribute__((used)) static struct { const void *a; const void *b; } pair_##old __attribute__((section("__DATA,__interpose"))) = {(const void *)&new,(const void *)&old};
INTERPOSE(fault_fcntl,fcntl)
INTERPOSE(fault_write,write)
INTERPOSE(fault_ftruncate,ftruncate)
INTERPOSE(fault_fsync,fsync)
