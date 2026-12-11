-- Whose Jenkins answer a job's cached builds are (History, Find builds,
-- pins): the controller's address and user when they were read. Rows read
-- under another address or user are not served, and the next read starts
-- the job over. NULL (rows from before this migration) counts as another.
ALTER TABLE jenkins_job_facts ADD COLUMN reader TEXT;
