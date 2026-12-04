-- Removes what scripts/cron/install.sql made: the three jobs and the two
-- Vault entries. Safe to run when they are not there. Run by
-- scripts/install-cron.sh --remove.

begin;

select cron.unschedule(jobname)
  from cron.job
 where jobname in ('nanode-reaper-tick', 'nanode-reaper-sweep', 'nanode-cron-history');

delete from vault.secrets where name in ('nanode_cron_url', 'nanode_cron_secret');

commit;
