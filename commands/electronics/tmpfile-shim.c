/* Linked into the ngspice that stage.sh builds, in place of the C library's
 * tmpfile().
 *
 * ngspice copies its input into a tmpfile() at every start. The C library
 * makes that file in /tmp and nowhere else. stratum-spice runs ngspice with
 * write access to one private directory only, so that call would fail. This
 * version makes the file in $TMPDIR, falling back to /tmp, and is otherwise
 * the same: an unnamed file, open for reading and writing, gone on close.
 *
 * The ngspice sources are not changed; the linker option --wrap=tmpfile
 * sends ngspice's calls here.
 */
#define _DEFAULT_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

FILE *__wrap_tmpfile(void);

FILE *__wrap_tmpfile(void)
{
    const char *dir = getenv("TMPDIR");
    char path[4096];
    int fd;
    FILE *file;

    if (dir == NULL || dir[0] == '\0')
        dir = "/tmp";
    if (snprintf(path, sizeof path, "%s/ngspice-XXXXXX", dir) >= (int) sizeof path)
        return NULL;
    fd = mkstemp(path);
    if (fd < 0)
        return NULL;
    unlink(path);
    file = fdopen(fd, "w+b");
    if (file == NULL)
        close(fd);
    return file;
}
