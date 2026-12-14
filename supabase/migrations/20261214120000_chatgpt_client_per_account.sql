-- The client id OpenAI issues at a ChatGPT registration belongs to the
-- ChatGPT account that registered it (its user and workspace), not to the
-- Nanode user: a later sign-in to another ChatGPT account that named it was
-- refused by OpenAI (3p_login_workspace_scope_denied). It is kept only with
-- the account's sign-in, in model_accounts.client_id; with no ChatGPT
-- account connected, a sign-in registers anew. The host id stays.
alter table public.chatgpt_hosts drop column client_id;
