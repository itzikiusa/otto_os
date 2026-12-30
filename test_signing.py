import json
import os
from pathlib import Path
import stat
import tempfile
import unittest
import zipfile
from unittest.mock import patch

import broker as b
from bundles import check_path, manifest, unpack


class ReviewTests(unittest.TestCase):
    def test_only_the_named_environment_and_owner_count(self):
        def row(uid=b.OWNER_ID, state="approved", eid=b.ENV_ID):
            return dict(state=state,user=dict(id=uid),environments=[dict(id=eid,name="release")])
        self.assertTrue(b.approved([row()]))
        for bad in ([], [row(12)], [row(eid=1)], [row(state="rejected")],
                    [row(),row(223)], [row(),row(state="rejected")]):
            self.assertFalse(b.approved(bad))

    def test_trigger_review_binds_exact_signer_and_ref(self):
        run=dict(event="push",head_sha="a"*40,head_branch=b.BRANCH,repository=dict(id=b.HOST_ID),run_attempt=1,
                 actor=dict(id=b.OWNER_ID),triggering_actor=dict(id=b.OWNER_ID),
                 path=".github/workflows/apple-sign.yml")
        b.check_run(run,"a"*40)
        for field,value in [("event","workflow_dispatch"),("head_sha","b"*40),
                            ("head_branch","main"),("repository",dict(id=0)),("actor",dict(id=4)),("run_attempt",2),
                            ("triggering_actor",dict(id=2)),("path","other.yml")]:
            with self.subTest(field=field),self.assertRaises(ValueError):
                b.check_run(dict(run,**{field:value}),"a"*40)

    def test_request_format(self):
        message=b.request_message(123,"a"*64)
        self.assertEqual((123,"a"*64),b.request_parts(message))
        for name in ("v0.2.0",message+"\ntext",message.upper(),message[:-1],message.replace("123","0")):
            with self.assertRaises(ValueError):
                b.request_parts(name)

    def test_one_empty_commit_only(self):
        old, new, tree, digest = "1"*40, "2"*40, "3"*40, "4"*64
        base = dict(sha=old, tree=dict(sha=tree))
        child = dict(sha=new, tree=dict(sha=tree), parents=[dict(sha=old)], message=b.request_message(23, digest))
        with patch.object(b, "api", side_effect=[child, base]):
            self.assertEqual(b.verified_request(new,old), (23,digest))
        for edit in (dict(tree=dict(sha=new)),dict(sha=old),dict(parents=[]),dict(parents=[dict(sha=new)]),
                     dict(parents=[dict(sha=old)]*2),dict(message="not a signing request")):
            with self.subTest(edit=edit), patch.object(b, "api", side_effect=[dict(child, **edit), base]):
                with self.assertRaises(ValueError):
                    b.verified_request(new, old)

    def test_missing_owner_review_stops_before_reading_the_transfer(self):
        old, new, digest = "1"*40, "2"*40, "3"*64
        with patch.object(b, "event_request", return_value=(old,new,123,digest)), \
                patch.object(b, "current", return_value=new), \
                patch.object(b, "verified_request", return_value=(123,digest)), \
                patch.object(b, "command", return_value=old.encode()), \
                patch.dict(os.environ, {"GITHUB_RUN_ID":"100"}), \
                patch.object(b.time, "sleep"), patch.object(b, "api", return_value=[]), \
                patch.object(b, "stage_assets") as transfer:
            with self.assertRaisesRegex(RuntimeError, "missing owner review"):
                b.runner(Path("unused"))
            transfer.assert_not_called()

    def test_manual_review_rejects_new_head_or_unreviewed_digest(self):
        new, digest = "a"*40, "b"*64
        state=dict(stage=23,base="1"*40,sha=digest)
        with tempfile.TemporaryDirectory() as tmp:
            folder=Path(tmp)
            (folder/"request-state.json").write_text(json.dumps(state))
            (folder/"request-commit").write_text(new)
            with patch.object(b, "owner",return_value="c"*40),patch.object(b,"api") as api:
                with self.assertRaisesRegex(ValueError, "newer signing request"):
                    b.approve(folder,456,digest)
                api.assert_not_called()
            with patch.object(b, "state_for",return_value=(state,{})),patch.object(b,"api") as api:
                with self.assertRaisesRegex(ValueError, "digest you reviewed"):
                    b.approve(folder,456,"d"*64)
                api.assert_not_called()

    def test_refuse_transfer_when_only_ordinary_release_tags_are_allowed(self):
        actor=dict(id=b.OWNER_ID,login=b.OWNER)
        host=dict(id=b.HOST_ID,owner=actor,permissions=dict(admin=True))
        env=dict(id=b.ENV_ID,protection_rules=[dict(type="required_reviewers",
                 reviewers=[dict(type="User",reviewer=actor)])],deployment_branch_policy=dict(custom_branch_policies=True))
        rules=dict(branch_policies=[dict(type="tag",name="v*")])
        with patch.object(b,"api",side_effect=[actor,host,env,rules]) as api:
            with self.assertRaisesRegex(ValueError, "not enabled"):
                b.submit(Path("unused"))
            self.assertTrue(all(len(c.args)==1 for c in api.call_args_list))

    def test_submit_only_fast_forwards_the_dedicated_branch(self):
        old,new,tree,digest = "a"*40, "b"*40, "c"*40, "f"*64
        base = dict(sha=old, tree=dict(sha=tree))
        child = dict(sha=new, tree=dict(sha=tree), parents=[dict(sha=old)], message=b.request_message(23, digest))
        branch = dict(ref="refs/heads/"+b.BRANCH, object=dict(sha=new))
        with tempfile.TemporaryDirectory() as tmp, patch.object(b,"current",return_value=old), \
                patch.object(b, "api", side_effect=[base, child, child, base, branch]) as api:
            self.assertEqual(b.request_push(old,23,digest,Path(tmp)),new)
            self.assertEqual(Path(tmp, "request-commit").read_text(),new)
            writes = [c.args for c in api.call_args_list if len(c.args)>1]
            self.assertEqual([x[:2] for x in writes],[(b.host("git/commits"),"POST"),
                             (b.host("git/refs/heads/"+b.BRANCH),"PATCH")])
            self.assertEqual(writes[0][2]["tree"],tree)
            self.assertEqual(writes[0][2]["parents"],[old])
            self.assertTrue(writes[0][2]["author"]["email"].endswith("@users.noreply.github.com"))
            self.assertEqual(writes[1][2],dict(sha=new,force=False))
        with patch.object(b,"current",return_value=new), patch.object(b,"api") as api:
            with self.assertRaises(ValueError):
                b.request_push(old,23,digest,Path(tmp))
            api.assert_not_called()

    def test_branch_protection_must_be_owner_only(self):
        refs = [dict(type=t,ruleset_id=i) for i,ts in enumerate(
                [("creation","update"),("deletion","non_fast_forward")],1) for t in ts]
        owner = dict(actor_type="User",actor_id=b.OWNER_ID,bypass_mode="always")
        writer = dict(target="branch",enforcement="active",bypass_actors=[owner],rules=refs[:2])
        immutable = dict(writer,bypass_actors=[],rules=refs[2:])
        def test(one, two):
            lookup={b.host("rules/branches/"+b.BRANCH): refs, b.host("rulesets/1"):one, b.host("rulesets/2"):two}
            with patch.object(b,"api",side_effect=lookup.__getitem__):
                b.check_rules()
        test(writer,immutable)
        for one,two in ((dict(writer,enforcement="disabled"),immutable),(dict(writer,bypass_actors=[]),immutable),
                        (dict(writer,bypass_actors=[owner,dict(owner,actor_id=4)]),immutable),
                        (writer,dict(immutable,bypass_actors=[owner])),(writer,dict(immutable,rules=refs[2:3]))):
            with self.assertRaises(ValueError):
                test(one,two)

    def test_event_must_be_one_protected_owner_push(self):
        old,new,digest="a"*40,"b"*40,"c"*64
        branch="refs/heads/"+b.BRANCH
        event=dict(before=old,after=new,created=False,forced=False,deleted=False,ref=branch,
                   head_commit=dict(id=new,message=b.request_message(2,digest)),sender=dict(id=b.OWNER_ID))
        with tempfile.TemporaryDirectory() as tmp:
            file=Path(tmp)/"event.json"
            env=dict(GITHUB_REPOSITORY_ID=str(b.HOST_ID),GITHUB_REPOSITORY=b.HOST,GITHUB_ACTOR_ID=str(b.OWNER_ID),
                     GITHUB_TRIGGERING_ACTOR=b.OWNER,GITHUB_EVENT_NAME="push",GITHUB_REF_TYPE="branch",
                     GITHUB_REF=branch,GITHUB_RUN_ATTEMPT="1",GITHUB_REF_PROTECTED="true",GITHUB_SHA=new,
                     GITHUB_EVENT_PATH=str(file))
            file.write_text(json.dumps(event))
            with patch.dict(os.environ, env, clear=True):
                self.assertEqual(b.event_request(),(old,new,2,digest))
                for key,value in (("GITHUB_REF","refs/heads/main"),("GITHUB_REF_TYPE","tag"),
                                  ("GITHUB_ACTOR_ID","45"),("GITHUB_REF_PROTECTED","false"),
                                  ("GITHUB_RUN_ATTEMPT","2"),("GITHUB_TRIGGERING_ACTOR","another")):
                    with patch.dict(os.environ,{key:value}), self.assertRaises(ValueError):
                        b.event_request()
                for edit in (dict(created=True),dict(forced=True),dict(deleted=True),dict(after=old),
                             dict(sender=dict(id=99)),dict(ref="refs/tags/test")):
                    file.write_text(json.dumps(dict(event,**edit)))
                    with self.assertRaises(ValueError):
                        b.event_request()

    def test_staging_is_private_and_digest_bound(self):
        sha="1"*64
        req=dict(name="request.zip",digest="sha256:"+sha,uploader=dict(id=b.OWNER_ID),state="uploaded",size=2)
        draft=dict(id=44,draft=True,tag_name=b.draft_tag(sha),author=dict(id=b.OWNER_ID),
                   target_commitish="a"*40,name="Temporary Apple signing transfer",assets=[req])
        def verify(r):
            return b.verify_stage(r,44,sha,"a"*40)
        self.assertEqual(set(verify(draft)),{"request.zip"})
        for edit in (dict(id=43),dict(draft=False),dict(tag_name="v1.0.1"),dict(author=dict(id=1)),
                     dict(name="wrong"),dict(target_commitish="1"*40),dict(assets=[req,req]),
                     dict(assets=[dict(req,digest="sha256:"+"2"*64)]),dict(assets=[dict(req,uploader=dict(id=12))]),
                     dict(assets=[dict(req,name="other.zip")]),dict(assets=[dict(req,size=0)])):
            with self.assertRaises(ValueError):
                verify(dict(draft,**edit))

    def test_owner_scope_applies_to_private_and_public_repos(self):
        m=dict(source=b.OWNER+"/sample",repository_id=53,revision="2"*40,
               apps=[dict(name="Sample.app",bundle="com.example.sample")])
        item=dict(owner=dict(id=b.OWNER_ID),full_name=m['source'],id=53,permissions=dict(admin=True))
        for private in (True,False):
            with patch.object(b,"api",side_effect=[dict(item,private=private),dict(sha=m['revision'])]):
                b.validate_source(m)
        for change in (dict(owner=dict(id=90)),dict(id=78),dict(permissions=dict(admin=False))):
            with patch.object(b,"api",return_value=dict(item,**change)), self.assertRaises(ValueError):
                b.validate_source(m)
        for change in (dict(source="other/test"),dict(revision="main"),dict(apps=m["apps"]*2)):
            with self.assertRaises(ValueError):
                manifest(dict(m,**change))

    def test_archive_limits(self):
        check_path("Sample.app/Contents/MacOS/Tool")
        check_path("Sample.app/Contents/CodeResources",signed=True)
        for name in ("../test","Sample.app/../test","Sample.app/Contents/MacOS/../../test",
                     "Sample.app/Contents/Frameworks/Evil","Sample.app/Contents/CodeResources",
                     "/Sample.app/Contents/MacOS/tool","Sample.app/Contents/Resources/test.app/Contents/a",
                     "Sample.app/Contents/Resources/.hidden","Sample.app/Contents/Resources/file:alias"):
            with self.assertRaises(ValueError):
                check_path(name)

    def test_reject_link_in_request(self):
        with tempfile.TemporaryDirectory() as folder:
            root=Path(folder)
            with zipfile.ZipFile(root/"in.zip","x") as z:
                z.writestr("request.json",json.dumps(dict(source=b.OWNER+"/sample",revision="1"*40,
                           repository_id=1,apps=[dict(name="Test.app",bundle="x.test")])))
                link=zipfile.ZipInfo("Test.app/Contents/Resources/test")
                link.external_attr=(stat.S_IFLNK|0o777)<<16
                z.writestr(link,"/tmp")
            with self.assertRaisesRegex(ValueError,"file type"):
                unpack(root/"in.zip",root/"out")


if __name__ == "__main__":
    unittest.main()
