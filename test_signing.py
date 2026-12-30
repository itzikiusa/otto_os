import json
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
        tag=b.tag_for(123, "c"*64)
        run=dict(event="push",head_sha="a"*40,head_branch=tag,repository=dict(id=b.HOST_ID),
                 actor=dict(id=b.OWNER_ID),triggering_actor=dict(id=b.OWNER_ID),
                 path=".github/workflows/apple-sign.yml")
        b.check_run(run,tag,"a"*40)
        for field,value in [("event","workflow_dispatch"),("head_sha","b"*40),
                            ("head_branch",tag+"9"),("repository",dict(id=0)),("actor",dict(id=4)),
                            ("triggering_actor",dict(id=2)),("path","other.yml")]:
            with self.subTest(field=field),self.assertRaises(ValueError):
                b.check_run(dict(run,**{field:value}),tag,"a"*40)

    def test_prepared_tag_format(self):
        tag=b.tag_for(123,"a"*64)
        self.assertEqual((123,"a"*64),b.tag_parts(tag))
        for name in ("v0.2.0",b.ANCHOR,tag+"/other",tag.upper(),tag[:-1],tag.replace("123","0")):
            with self.assertRaises(ValueError):
                b.tag_parts(name)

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
