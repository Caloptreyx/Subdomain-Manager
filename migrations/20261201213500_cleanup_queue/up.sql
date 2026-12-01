CREATE INDEX dev_caloptreyx_subdomains_subdomains_allocation_uuid_idx
    ON dev_caloptreyx_subdomains_subdomains (allocation_uuid)
    WHERE allocation_uuid IS NOT NULL;

CREATE TABLE dev_caloptreyx_subdomains_cleanup (
    id BIGSERIAL PRIMARY KEY,
    domain_uuid UUID NOT NULL REFERENCES dev_caloptreyx_subdomains_domains(uuid) ON DELETE CASCADE,
    records JSONB NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    next_attempt TIMESTAMPTZ NOT NULL DEFAULT now(),
    created TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX dev_caloptreyx_subdomains_cleanup_next_attempt_idx
    ON dev_caloptreyx_subdomains_cleanup (next_attempt);

CREATE INDEX dev_caloptreyx_subdomains_cleanup_domain_uuid_idx
    ON dev_caloptreyx_subdomains_cleanup (domain_uuid);
