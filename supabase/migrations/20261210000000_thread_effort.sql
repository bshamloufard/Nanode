-- How hard a thread's model works: one of the efforts the model accepts
-- (`GET /v1/models`), checked by the control plane when the thread is
-- created. Null means the model's own default. The model proxy sets it on
-- every call the thread makes.
alter table threads add column effort text;
