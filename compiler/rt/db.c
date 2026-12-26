/* Keel runtime: SQLite (std module db). Linked only into programs that use db. */
#include "keel.h"

#include <sqlite3.h>

struct KDbB {
  sqlite3 *db;
  sqlite3_stmt *st;
};

static KStr k_err(sqlite3 *db) { return k_str_from_c(db ? sqlite3_errmsg(db) : "cannot open database"); }

void k_db_drop(KDb d) {
  if (!d) return;
  if (d->st) sqlite3_finalize(d->st);
  sqlite3_close(d->db);
  free(d);
}

KDb rt_db__open(KStr path, KStr *err, KLoc l) {
  (void)l;
  char *c = k_cstr(path);
  sqlite3 *db = NULL;
  int rc = sqlite3_open(c, &db);
  free(c);
  if (rc != SQLITE_OK) {
    k_str_drop(*err);
    *err = k_err(db);
    sqlite3_close(db);
    return NULL;
  }
  sqlite3_busy_timeout(db, 5000);
  KDb d = k_alloc((int64_t)sizeof(struct KDbB));
  d->db = db;
  d->st = NULL;
  return d;
}

static KDb k_db(KDb d, KLoc l) {
  if (!d) k_panic("database is closed", l);
  return d;
}

bool rt_Db__prepare(KDb *self, KStr sql, KStr *err, KLoc l) {
  KDb d = k_db(*self, l);
  if (d->st) {
    sqlite3_finalize(d->st);
    d->st = NULL;
  }
  if (sqlite3_prepare_v2(d->db, (const char *)k_str_data(&sql), (int)sql.n, &d->st, NULL) != SQLITE_OK) {
    k_str_drop(*err);
    *err = k_err(d->db);
    d->st = NULL;
    return false;
  }
  return true;
}

static sqlite3_stmt *k_st(KDb d, KLoc l) {
  if (!k_db(d, l)->st) k_panic("no prepared statement", l);
  return d->st;
}

void rt_Db__bind_null(KDb *self, int64_t i, KLoc l) { sqlite3_bind_null(k_st(*self, l), (int)i); }
void rt_Db__bind_int(KDb *self, int64_t i, int64_t v, KLoc l) { sqlite3_bind_int64(k_st(*self, l), (int)i, v); }
void rt_Db__bind_real(KDb *self, int64_t i, double v, KLoc l) { sqlite3_bind_double(k_st(*self, l), (int)i, v); }
void rt_Db__bind_text(KDb *self, int64_t i, KStr v, KLoc l) {
  sqlite3_bind_text(k_st(*self, l), (int)i, v.n ? (const char *)k_str_data(&v) : "", (int)v.n, SQLITE_TRANSIENT);
}

int64_t rt_Db__step(KDb *self, KStr *err, KLoc l) {
  KDb d = *self;
  int rc = sqlite3_step(k_st(d, l));
  if (rc == SQLITE_ROW) return 1;
  if (rc == SQLITE_DONE) return 0;
  k_str_drop(*err);
  *err = k_err(d->db);
  return -1;
}

int64_t rt_Db__ncols(KDb self, KLoc l) { return sqlite3_column_count(k_st(self, l)); }
KStr rt_Db__col_name(KDb self, int64_t i, KLoc l) { return k_str_from_c(sqlite3_column_name(k_st(self, l), (int)i)); }
int64_t rt_Db__col_type(KDb self, int64_t i, KLoc l) { return sqlite3_column_type(k_st(self, l), (int)i); }
int64_t rt_Db__col_int(KDb self, int64_t i, KLoc l) { return sqlite3_column_int64(k_st(self, l), (int)i); }
double rt_Db__col_real(KDb self, int64_t i, KLoc l) { return sqlite3_column_double(k_st(self, l), (int)i); }
KStr rt_Db__col_text(KDb self, int64_t i, KLoc l) {
  sqlite3_stmt *st = k_st(self, l);
  const unsigned char *t = sqlite3_column_text(st, (int)i);
  int n = sqlite3_column_bytes(st, (int)i);
  KStr s = {0};
  if (t && n) k_str_append(&s, t, n);
  return s;
}

void rt_Db__finish(KDb *self, KLoc l) {
  KDb d = k_db(*self, l);
  if (d->st) sqlite3_finalize(d->st);
  d->st = NULL;
}

int64_t rt_Db__changes(KDb self, KLoc l) { return sqlite3_changes(k_db(self, l)->db); }
int64_t rt_Db_last_id(KDb self, KLoc l) { return sqlite3_last_insert_rowid(k_db(self, l)->db); }
