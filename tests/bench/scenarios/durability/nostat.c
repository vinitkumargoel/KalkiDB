#define _GNU_SOURCE
#include <dlfcn.h>
#include <sys/stat.h>
// leaves out the times that fstat asks for; nothing else changes
int statx(int d,const char*restrict p,int f,unsigned m,struct statx*restrict b){static int(*r)(int,const char*,int,unsigned,struct statx*);if(!r)r=dlsym(RTLD_NEXT,"statx");return r(d,p,f,m&~(STATX_MTIME|STATX_CTIME),b);}
