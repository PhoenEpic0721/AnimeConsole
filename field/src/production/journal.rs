//! An operation is durable before dispatch. A lost reply cannot turn into a
//! second write. Reconciliation is read-only outside SQLite.
use super::*;
const LIFETIME: i64 = 600;
fn seal(id: &str, kind: &str, rev: i64, expiry: i64, input: &Json, proposal: &Json) -> R<String> {
    let mut body = json!([id, kind, rev, expiry, input, proposal]);
    body.sort_all_objects();
    Ok(hash(serde_json::to_vec(&body)?))
}
pub(super) struct Ticket {
    pub kind: String,
    pub input: Json,
    pub proposal: Json,
    pub revision: i64,
    pub expires: i64,
    pub digest: String,
}
impl Db {
    pub fn plan(&self, kind: &str, input: &Json, proposal: &Json, start: bool) -> R<Json> {
        let id = self.id()?;
        let rev = self.revision()?;
        let at = now();
        let deadline = time().timestamp() + LIFETIME;
        let digest = seal(&id, kind, rev, deadline, input, proposal)?;
        self.change("INSERT INTO ac02_commands(id,kind,state,revision,expires,input,proposal,digest,created,updated) VALUES(?,?,?,?,?,?,?,?,?9,?9)",sql![&id,kind,if start{"running"}else{"preview"},rev,deadline,input.to_string(),proposal.to_string(),&digest,&at])?;
        Ok(
            json!({"id":id,"type":kind,"revision":rev,"digest":digest,"expires":deadline,"proposal":proposal}),
        )
    }
    pub fn ticket(&self, id: &str) -> R<Ticket> {
        require(valid_hex(id, 32), "command")?;
        let row = self.one(
            "SELECT kind,input,proposal,revision,expires,digest FROM ac02_commands WHERE id=?",
            sql![id],
        )?;
        let t = Ticket {
            kind: row.string(0)?,
            input: row.json(1)?,
            proposal: row.json(2)?,
            revision: row.n(3)?,
            expires: row.n(4)?,
            digest: row.string(5)?,
        };
        require(
            t.digest == seal(id, &t.kind, t.revision, t.expires, &t.input, &t.proposal)?,
            "changed",
        )?;
        Ok(t)
    }
    pub fn status(&self, id: &str) -> R<Json> {
        require(valid_hex(id, 32), "command")?;
        let r = self.one(
            "SELECT kind,state,coalesce(outcome,'null'),updated FROM ac02_commands WHERE id=?",
            sql![id],
        )?;
        Ok(json!({"id":id,"kind":r.s(0)?,"state":r.s(1)?,"result":r.json(2)?,"updated":r.s(3)?}))
    }
    pub fn claim(&self, id: &str, t: &Ticket, observed: &Json) -> R<()> {
        let ts = time().timestamp();
        require(t.expires >= ts && t.expires <= ts + LIFETIME, "expired")?;
        require(
            t.revision == self.revision()? && t.proposal == *observed,
            "stale",
        )?;
        self.change("UPDATE ac02_commands SET state='running',updated=? WHERE id=? AND state='preview' AND digest=? AND revision=(SELECT revision FROM ac02_profile WHERE id=1)",sql![now(),id,&t.digest])
    }
    pub fn finish(&self, id: &str, outcome: R<Json>) -> R<Json> {
        let review=self.count("SELECT count(*) FROM ac02_steps WHERE command_id=? AND state IN ('prepared','dispatched','review')",sql![id])?;
        let success = outcome.as_ref().is_ok_and(|v| v["ok"] != false);
        let state = if review > 0 {
            "review"
        } else if success {
            "succeeded"
        } else {
            "failed"
        };
        let result = outcome.unwrap_or_else(|Fault(c)| json!({"ok":false,"code":c}));
        self.change(
            "UPDATE ac02_commands SET state=?,outcome=?,updated=? WHERE id=? AND state='running'",
            sql![state, result.to_string(), now(), id],
        )?;
        self.status(id)
    }
    pub fn uncertain(&self, subject: &str) -> R<bool> {
        Ok(self.count("SELECT count(*) FROM ac02_steps WHERE subject=? AND state IN ('prepared','dispatched','review')",sql![subject])?>0)
    }
    pub fn interrupt(&self) -> R<()> {
        // Only called while both exclusive leases are held. No other command is running.
        let when = now();
        self.transaction(true,||{
   self.exec("UPDATE ac02_steps SET state=CASE state WHEN 'prepared' THEN 'reverted' ELSE 'review' END,updated=? WHERE state IN ('prepared','dispatched')",sql![&when])?;
   self.exec("UPDATE ac02_commands SET state=CASE WHEN EXISTS(SELECT 1 FROM ac02_steps s WHERE s.command_id=ac02_commands.id AND s.state='review') THEN 'review' ELSE 'failed' END,outcome=?,updated=? WHERE state='running'",sql![json!({"ok":false,"code":"interrupted"}).to_string(),&when])?;
   self.exec("UPDATE runs SET status='failed',stage='interrupted',ended_at=?1,heartbeat_at=?1,error_category='interrupted' WHERE build_id=?2 AND ended_at IS NULL",sql![&when,BUILD_ID])
  })
    }
}
/// Each step has a bounded scope. A durable intent remains discoverable on panic,
/// power loss or an accepted request whose response never arrived.
pub(super) struct Step<'a> {
    pub ctx: &'a Session,
    pub id: String,
}
impl<'a> Step<'a> {
    pub fn start(
        ctx: &'a Session,
        command: &'a str,
        kind: &str,
        subject: &str,
        intent: &Json,
    ) -> R<Self> {
        ctx.external()?;
        let db = &ctx.db;
        require(!db.uncertain(subject)?, "review_required")?;
        let id = db.id()?;
        let data = intent.to_string();
        require(data.len() <= 2 * 1024 * 1024, "size")?;
        let envelope = json!({"effect":intent,"checksum":hash_json(intent)});
        db.change("INSERT INTO ac02_steps(id,command_id,kind,subject,state,intent,created,updated) SELECT ?1,id,?3,?4,'prepared',?5,?6,?6 FROM ac02_commands WHERE id=?2 AND state='running'",sql![&id,command,kind,subject,envelope.to_string(),now()])?;
        Ok(Self { ctx, id })
    }
    /// Seal the exact staged file while its rename handle is still held. A
    /// later review must never move a different file with identical contents.
    pub fn bind_file(&self, file: crate::nfo::FileIdentity) -> R<()> {
        let db = &self.ctx.db;
        let mut intent = db
            .one(
                "SELECT intent FROM ac02_steps WHERE id=? AND state='prepared'",
                sql![&self.id],
            )?
            .json(0)?;
        require(
            intent["checksum"] == hash_json(&intent["effect"])
                && intent["effect"].get("file").is_none(),
            "changed",
        )?;
        intent["effect"]["file"] = json!(file);
        intent["checksum"] = json!(hash_json(&intent["effect"]));
        db.change(
            "UPDATE ac02_steps SET intent=?,updated=? WHERE id=? AND state='prepared'",
            sql![intent.to_string(), now(), &self.id],
        )
    }
    pub fn dispatch(&self) -> R<()> {
        self.ctx.external()?;
        let ts = time().timestamp();
        self.ctx.db.change("UPDATE ac02_steps SET state='dispatched',updated=? WHERE id=? AND state='prepared' AND command_id IN (SELECT id FROM ac02_commands WHERE state='running' AND expires BETWEEN ? AND ?)",sql![now(),&self.id,ts,ts+LIFETIME])
    }
    pub fn confirm(&self, observation: &Json, f: impl FnOnce(&Db) -> R<()>) -> R<()> {
        let db = &self.ctx.db;
        db.transaction(true,||{
   f(db)?;
   db.change("UPDATE ac02_steps SET state='verified',observation=?,updated=? WHERE id=? AND state='dispatched'",sql![observation.to_string(),now(),&self.id])?;db.bump()
  })
    }
    pub fn guard<T>(&self, run: impl FnOnce() -> R<T>) -> R<T> {
        let result = run();
        if let Err(e) = &result {
            self.ctx.db.exec("UPDATE ac02_steps SET state=CASE state WHEN 'prepared' THEN 'reverted' ELSE 'review' END,observation=?,updated=? WHERE id=? AND state IN ('prepared','dispatched')",sql![json!({"code":e.0}).to_string(),now(),&self.id])?;
        }
        result
    }
}
