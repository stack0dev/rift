/* macOS fault injection for tests/review_wal2.rs: while the file named by
   RIFT_FAULT_MARKER exists, F_FULLFSYNC on wal.log fails with EIO, and after that
   every ftruncate fails too. Build: cc -dynamiclib -o target/fail_flush.dylib
   tests/fault/fail_flush.c */
#include <fcntl.h>
#include <unistd.h>
#include <stdarg.h>
#include <stdlib.h>
#include <errno.h>
#include <string.h>
static int failed;
static int armed(void) { const char *p=getenv("RIFT_FAULT_MARKER"); return p && access(p,F_OK)==0; }
static int fault_fcntl(int fd,int cmd,...) {
 if(cmd==F_FULLFSYNC) {
  char path[4096]=""; fcntl(fd,F_GETPATH,path);
  if(armed() && strstr(path,"/wal.log")) {failed=1; errno=EIO; return -1;}
  return fcntl(fd,cmd);
 }
 if(cmd==F_GETFL || cmd==F_GETFD) return fcntl(fd,cmd);
 va_list args; va_start(args,cmd); void *arg=va_arg(args,void *); va_end(args); return fcntl(fd,cmd,arg);
}
static int fault_ftruncate(int fd,off_t len) {
 if(failed && armed()) {errno=EIO; return -1;}
 return ftruncate(fd,len);
}
#define INTERPOSE(new,old) __attribute__((used)) static struct { const void *a; const void *b; } pair_##old __attribute__((section("__DATA,__interpose"))) = {(const void *)&new,(const void *)&old};
INTERPOSE(fault_fcntl,fcntl)
INTERPOSE(fault_ftruncate,ftruncate)
