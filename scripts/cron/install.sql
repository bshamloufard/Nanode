-- Nanode's reaper on Supabase Cron: the backstop that calls the control
-- plane while it is asleep, restarting or down (data-model.md, The reaper).
-- Run by scripts/install-cron.sh, which sets :nanode_url (the control
-- plane's public address) and :nanode_secret (CRON_SHARED_SECRET). Safe to
-- run again: it updates the stored values and replaces the jobs by name.
--
-- The two values go to the server as bind parameters (psql's \bind, psql
-- 16 or newer), never inside a statement's text, so they are not in
-- pg_stat_activity.query or in a logged statement.
--
-- The address and the bearer are kept in Supabase Vault, so the jobs' text
-- (cron.job.command, visible to anyone who can read cron.job) holds
-- neither; each run reads them from vault.decrypted_secrets.
--
-- pg_net sends each request after the job's transaction commits and does
-- not wait for, retry or act on the answer, so the jobs work the same with
-- a route that answers at once and does its work afterwards. The timeout
-- only bounds how long pg_net keeps the connection open for the answer it
-- records in net._http_response; a missed call is made up by the next one.

begin;

select vault.update_secret(id, $1)
  from vault.secrets where name = 'nanode_cron_url' \bind :nanode_url \g
select vault.create_secret($1, 'nanode_cron_url', 'Nanode: the control plane address Supabase Cron calls')
  where not exists (select 1 from vault.secrets where name = 'nanode_cron_url') \bind :nanode_url \g

select vault.update_secret(id, $1)
  from vault.secrets where name = 'nanode_cron_secret' \bind :nanode_secret \g
select vault.create_secret($1, 'nanode_cron_secret', 'Nanode: CRON_SHARED_SECRET, the bearer of the cron routes')
  where not exists (select 1 from vault.secrets where name = 'nanode_cron_secret') \bind :nanode_secret \g

-- Every minute: one reaper pass.
select cron.schedule('nanode-reaper-tick', '* * * * *', $job$
  select net.http_post(
    url := (select decrypted_secret from vault.decrypted_secrets where name = 'nanode_cron_url') || '/internal/cron/tick',
    body := '{}'::jsonb,
    headers := jsonb_build_object(
      'Content-Type', 'application/json',
      'Authorization', 'Bearer ' || (select decrypted_secret from vault.decrypted_secrets where name = 'nanode_cron_secret')),
    timeout_milliseconds := 30000)
$job$);

-- Hourly, off the hour: the sweep.
select cron.schedule('nanode-reaper-sweep', '17 * * * *', $job$
  select net.http_post(
    url := (select decrypted_secret from vault.decrypted_secrets where name = 'nanode_cron_url') || '/internal/cron/sweep',
    body := '{}'::jsonb,
    headers := jsonb_build_object(
      'Content-Type', 'application/json',
      'Authorization', 'Bearer ' || (select decrypted_secret from vault.decrypted_secrets where name = 'nanode_cron_secret')),
    timeout_milliseconds := 30000)
$job$);

-- Daily: pg_cron never deletes run history, and a job every minute writes
-- 1,440 rows a day. Only these jobs' rows older than a week go.
select cron.schedule('nanode-cron-history', '41 3 * * *', $job$
  delete from cron.job_run_details
   where jobid in (select jobid from cron.job where jobname like 'nanode-%')
     and end_time < now() - interval '7 days'
$job$);

commit;

select jobname, schedule from cron.job where jobname like 'nanode-%' order by jobname;
