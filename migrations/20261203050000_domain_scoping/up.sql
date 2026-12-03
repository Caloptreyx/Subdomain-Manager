ALTER TABLE dev_caloptreyx_subdomains_domains
    ADD COLUMN allowed_nest_uuids UUID[] NOT NULL DEFAULT '{}',
    ADD COLUMN allowed_egg_uuids UUID[] NOT NULL DEFAULT '{}';
