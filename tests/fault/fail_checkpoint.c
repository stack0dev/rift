/* Fail the fsync after checkpoint truncates wal.log. */
#include <fcntl.h>
#include <unistd.h>
#include <stdlib.h>
#include <errno.h>
#include <string.h>
#include <sys/stat.h>
static int fault_fsync(int fd) {
 const char *p=getenv("RIFT_FAULT_MARKER"); char path[4096]=""; struct stat s;
 fcntl(fd,F_GETPATH,path);
 if(p && access(p,F_OK)==0 && strstr(path,"/wal.log") && fstat(fd,&s)==0 && s.st_size==0) {errno=EIO; return -1;}
 return fsync(fd);
}
__attribute__((used)) static struct { const void *a; const void *b; } pair_fsync __attribute__((section("__DATA,__interpose"))) = {(const void *)&fault_fsync,(const void *)&fsync};
