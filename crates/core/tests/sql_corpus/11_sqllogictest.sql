-- A sample of the queries in SQLite's own test suite, sqllogictest, chosen by rule and not by hand.
-- Every other file here was written by people who work on this SQL engine; these statements were not.
--
-- Source:  https://www.sqlite.org/sqllogictest, check-in ab599cbdd0976a63c5cfc7755588f716a7621f27 (2026-10-07),
--          fetched on 2026-12-23 with `fossil clone`.
-- Licence: Copyright (c) 2008 D. Richard Hipp. Its COPYRIGHT.md says "you can redistribute it and/or modify the code
--          as you see fit. No attribution is required", and offers the GPL, BSD, MIT and CC0 licences to choose from.
--
-- The rule:
-- 1. Start from test/select1.test to test/select5.test, the numbered files at the top of the suite.
-- 2. Leave out a file whose INSERT statements contain NULL, because our ordinary columns cannot hold one.
--    That leaves out select2 and select3, which ask the same kinds of question as select1.
-- 3. Leave out records that are conditional on the database (`skipif` and `onlyif`). These files have none.
-- 4. From each remaining file take every 23rd `query` record, in file order: numbers 23, 46, 69 and so on.
--    That is 43 of the 1000 in select1, 123 of the 2832 in select4 and 31 of the 732 in select5.
-- 5. Leave out a statement that uses a feature we have decided not to support. In this sample those are:
--    `EXISTS`, `EXCEPT`, `INTERSECT`, and a subquery used as a value, which is any `(SELECT` not after `EXISTS` or `IN`.
--    That leaves out 23 from select1, 37 from select4 and none from select5,
--    and leaves 20 from select1, 86 from select4 and 31 from select5.
--
-- A comment above each statement gives its file and the number of its record.
-- The statements are as in the source, with two mechanical changes:
-- each file has its own `t1`, so table `tN` of `selectF.test` is called `selectF_tN` here, and each statement ends in `;`.
-- The expected results in the source are not used. As in every corpus file, we compare with SQLite itself.
--
-- The tables and all of their rows are in the `-- fixture:` lines at the end of this file,
-- with the rows of each table gathered into one INSERT.

-- select1.test

-- select1 69
SELECT CASE WHEN a<b-3 THEN 111 WHEN a<=b THEN 222
        WHEN a<b+3 THEN 333 ELSE 444 END,
       a+b*2+c*3+d*4+e*5
  FROM select1_t1
 WHERE c BETWEEN b-2 AND d+2
   AND d>e
 ORDER BY 1,2;

-- select1 161
SELECT a+b*2+c*3,
       a+b*2
  FROM select1_t1
 WHERE a>b
   AND d NOT BETWEEN 110 AND 150
 ORDER BY 2,1;

-- select1 184
SELECT c,
       a+b*2,
       e
  FROM select1_t1
 WHERE e+d BETWEEN a+b-10 AND c+130
    OR d NOT BETWEEN 110 AND 150
 ORDER BY 1,2,3;

-- select1 230
SELECT a-b,
       a+b*2+c*3
  FROM select1_t1
 WHERE (a>b-2 AND a<b+2)
    OR d NOT BETWEEN 110 AND 150
    OR d>e
 ORDER BY 1,2;

-- select1 253
SELECT c
  FROM select1_t1
 WHERE d NOT BETWEEN 110 AND 150
 ORDER BY 1;

-- select1 299
SELECT b-c,
       e,
       c-d,
       a-b
  FROM select1_t1
 WHERE b>c
    OR c BETWEEN b-2 AND d+2
    OR d NOT BETWEEN 110 AND 150
 ORDER BY 4,1,2,3;

-- select1 322
SELECT CASE WHEN a<b-3 THEN 111 WHEN a<=b THEN 222
        WHEN a<b+3 THEN 333 ELSE 444 END,
       a+b*2+c*3+d*4+e*5,
       CASE a+1 WHEN b THEN 111 WHEN c THEN 222
        WHEN d THEN 333  WHEN e THEN 444 ELSE 555 END,
       (a+b+c+d+e)/5,
       c-d
  FROM select1_t1
 ORDER BY 2,4,5,1,3;

-- select1 414
SELECT e,
       a+b*2+c*3+d*4,
       (a+b+c+d+e)/5
  FROM select1_t1
 ORDER BY 2,3,1;

-- select1 437
SELECT b,
       CASE WHEN a<b-3 THEN 111 WHEN a<=b THEN 222
        WHEN a<b+3 THEN 333 ELSE 444 END,
       d
  FROM select1_t1
 ORDER BY 3,2,1;

-- select1 552
SELECT abs(b-c)
  FROM select1_t1
 ORDER BY 1;

-- select1 575
SELECT b-c,
       a+b*2,
       b
  FROM select1_t1
 ORDER BY 2,3,1;

-- select1 621
SELECT a+b*2+c*3+d*4
  FROM select1_t1
 ORDER BY 1;

-- select1 644
SELECT a+b*2,
       a
  FROM select1_t1
 WHERE c BETWEEN b-2 AND d+2
    OR (e>c OR e<d)
    OR (e>a AND e<b)
 ORDER BY 2,1;

-- select1 690
SELECT abs(a),
       a+b*2+c*3+d*4+e*5
  FROM select1_t1
 WHERE e+d BETWEEN a+b-10 AND c+130
    OR b>c
 ORDER BY 2,1;

-- select1 759
SELECT (a+b+c+d+e)/5,
       b-c,
       a
  FROM select1_t1
 ORDER BY 3,1,2;

-- select1 782
SELECT b,
       a-b,
       a+b*2+c*3+d*4+e*5,
       a+b*2+c*3,
       c,
       c-d
  FROM select1_t1
 WHERE (c<=d-2 OR c>=d+2)
 ORDER BY 5,3,4,6,1,2;

-- select1 851
SELECT e,
       d-e,
       a+b*2+c*3
  FROM select1_t1
 ORDER BY 2,3,1;

-- select1 874
SELECT c-d,
       a-b,
       b
  FROM select1_t1
 WHERE c BETWEEN b-2 AND d+2
 ORDER BY 3,1,2;

-- select1 897
SELECT a-b,
       a+b*2
  FROM select1_t1
 WHERE d NOT BETWEEN 110 AND 150
    OR (c<=d-2 OR c>=d+2)
    OR a>b
 ORDER BY 1,2;

-- select1 966
SELECT a+b*2+c*3+d*4+e*5,
       a-b,
       b,
       a+b*2+c*3+d*4,
       a+b*2+c*3,
       d-e,
       abs(b-c)
  FROM select1_t1
 WHERE b>c
   AND a>b
   AND c>d
 ORDER BY 4,2,1,7,5,6,3;

-- select4.test

-- select4 92
  SELECT d4 FROM select4_t4
   WHERE (e4=480)
      OR e4 in (296,554,381,835,719,273,38)
UNION
  SELECT a1 FROM select4_t1
   WHERE e1 in (56,855,468,96,72,683,158,763,298)
      OR b1 in (570,879,781,584,447,914,726);

-- select4 460
  SELECT a7 FROM select4_t7
   WHERE (e7=506 OR 906=c7)
UNION
  SELECT b1 FROM select4_t1
   WHERE (d1=922 OR d1=4 OR b1=779)
      OR c1 in (814,48,296)
UNION
  SELECT a5 FROM select4_t5
   WHERE (924=c5 AND 851=a5 AND 732=e5 AND b5=338);

-- select4 552
  SELECT c6 FROM select4_t6
   WHERE (430=c6 OR d6=488)
UNION
  SELECT a2 FROM select4_t2
   WHERE (251=c2 AND 749=d2 AND 714=b2)
      OR (894=c2)
      OR (707=e2)
UNION ALL
  SELECT e3 FROM select4_t3
   WHERE (995=a3 AND 833=e3 AND 508=d3)
      OR (c3=272);

-- select4 575
  SELECT c2 FROM select4_t2
   WHERE (944=a2)
      OR (141=c2 OR b2=278 OR c2=344)
      OR c2 in (512,511,509,312,292,722,220,65,996,107,193,551,251,830)
UNION
  SELECT c6 FROM select4_t6
   WHERE a6 in (740,211,251,359,821)
      OR (699=b6 OR e6=754)
      OR (c6=752 AND 550=e6);

-- select4 644
  SELECT b1 FROM select4_t1
   WHERE (d1=310 OR 276=a1)
      OR a1 in (170,579,996,767,864,337,936,591,395,314,173,604,20)
      OR (32=b1 AND d1=793)
UNION
  SELECT a2 FROM select4_t2
   WHERE (442=a2 OR d2=215)
      OR (337=c2)
      OR (b2=634);

-- select4 943
  SELECT d6 FROM select4_t6
   WHERE (c6=45 AND 73=d6 AND 474=a6 AND e6=617)
      OR e6 in (969,283,634,668,395,91,31,211,847,329)
      OR e6 in (14,95,550,595,523,329,798,100)
UNION ALL
  SELECT e8 FROM select4_t8
   WHERE (d8=511)
      OR c8 in (260,404,544,187,998,461)
      OR (756=d8 AND e8=933);

-- select4 966
  SELECT e9 FROM select4_t9
   WHERE a9 in (694,41,149,450,739,215)
      OR (187=c9)
UNION
  SELECT b3 FROM select4_t3
   WHERE e3 in (254,774,896,464,136,975,844,321,593,972,193)
UNION
  SELECT d5 FROM select4_t5
   WHERE (c5=44 AND 193=b5)
      OR (598=c5 AND a5=757 AND d5=521)
      OR (601=c5 AND b5=56);

-- select4 1035
SELECT d3+805+a3, d1+426, d2
  FROM select4_t2, select4_t1, select4_t3
 WHERE 395=a1
   AND 913=a3
   AND c2 in (283,810,823,582,233,878,411);

-- select4 1058
SELECT d1*631, a4+637+a1, a8, x6, c2, e3
  FROM select4_t6, select4_t8, select4_t2, select4_t3, select4_t4, select4_t1
 WHERE e8 in (548,632,981,646,63,487,859)
   AND a2 in (651,814,709,445,863)
   AND d6 in (729,729,924,807,458,956)
   AND (a3=490 OR a3=697)
   AND (114=b4 OR b4=802)
   AND a1=553;

-- select4 1081
SELECT b9*644+c9, x8, x5, a1*796, x3, e4*628
  FROM select4_t9, select4_t1, select4_t4, select4_t3, select4_t5, select4_t8
 WHERE e8=320
   AND c5=c9
   AND b4=901
   AND a1 in (864,544,637,553,451,640)
   AND 337=a3
   AND a9 in (847,757,919,953);

-- select4 1104
SELECT e5, b2*474
  FROM select4_t5, select4_t2
 WHERE 147=c5
   AND 428=e2;

-- select4 1127
SELECT c5, e8*970, x7
  FROM select4_t7, select4_t8, select4_t5
 WHERE c5=668
   AND (310=e8 OR 63=e8 OR 22=e8)
   AND e7 in (103,595,988,92,979,234);

-- select4 1150
SELECT b1+611+d1, c8, a6+c2, e4, d2, x9, e5+d6
  FROM select4_t1, select4_t9, select4_t8, select4_t4, select4_t5, select4_t2, select4_t6
 WHERE (362=d2 OR 931=d2 OR d2=488 OR d2=723)
   AND (618=d9 OR d9=720)
   AND 608=b4
   AND 175=e8
   AND c5 in (625,222,747)
   AND d6 in (2,901,161,929,393,711,151)
   AND 109=a1;

-- select4 1173
SELECT d4, b7, x8, c6*47
  FROM select4_t6, select4_t7, select4_t8, select4_t4
 WHERE d6=185
   AND e7 in (248,254,638,290,689,27,841)
   AND 476=e8
   AND (b4=735 OR 721=b4);

-- select4 1196
SELECT e9*614+b2, x5, x2, a8, d6
  FROM select4_t5, select4_t6, select4_t9, select4_t2, select4_t8
 WHERE e8 in (904,442,381,792,204,635)
   AND b9 in (426,524,549,15,864,525,936)
   AND d6 in (21,337,942)
   AND a2 in (789,315,796,522,910,56,769,637)
   AND 443=c5;

-- select4 1219
SELECT a5+276+d3, a3+728, x7
  FROM select4_t7, select4_t3, select4_t5
 WHERE e7 in (826,782,595,561,372)
   AND a3=d7
   AND c5 in (734,924,733,579,384);

-- select4 1242
SELECT b4, x6
  FROM select4_t6, select4_t4
 WHERE 855=d6
   AND b4 in (986,644,901);

-- select4 1265
SELECT e6+b3, e8, e3+c3, c7+986+c7, c5*40+b3
  FROM select4_t8, select4_t3, select4_t6, select4_t7, select4_t5
 WHERE 186=e8
   AND d6=942
   AND c5 in (844,734,18,27,598,941)
   AND 262=a3
   AND e7 in (508,291,122,841,860);

-- select4 1288
SELECT d2, c5, b1*285+d5
  FROM select4_t1, select4_t2, select4_t5
 WHERE 963=a1
   AND c5 in (313,485,721,934,756,805)
   AND c2 in (193,274,830,466,810);

-- select4 1311
SELECT b9, b2+766, e8, x4, d1*77, c7+c9
  FROM select4_t9, select4_t2, select4_t4, select4_t8, select4_t1, select4_t7
 WHERE a1=866
   AND b4 in (289,243,480,76,261,765)
   AND e7=31
   AND 893=e8
   AND b9 in (936,74,880,525,211,26,900,152)
   AND a2=966;

-- select4 1334
SELECT x6, a1*716, d8
  FROM select4_t1, select4_t8, select4_t6
 WHERE d6=a8
   AND a1 in (810,147,461,536,674,231,607,738)
   AND 617=e8;

-- select4 1357
SELECT b9, e7, e6+e5, d5+c9, x2
  FROM select4_t5, select4_t6, select4_t9, select4_t7, select4_t2
 WHERE e7 in (31,456,782,455,945,688,120,455)
   AND d9=b7
   AND d6 in (667,36,223)
   AND 628=b2
   AND c5 in (915,922,924,196,734,37,601,820);

-- select4 1380
SELECT c5, a7+841+d7, x3, a6*156
  FROM select4_t7, select4_t5, select4_t3, select4_t6
 WHERE a3 in (822,335,513,594,181)
   AND 455=e7
   AND c5 in (927,689,37,293,384)
   AND d6 in (931,750,428);

-- select4 1403
SELECT a1+381, b6*441, a3*360+a6, a2
  FROM select4_t2, select4_t6, select4_t3, select4_t1
 WHERE a1=e6
   AND d6 in (197,855,192,467,453,469,147,901)
   AND a3 in (275,499,380,776)
   AND d2 in (137,931,836,844,723,892);

-- select4 1426
SELECT x2, e5+917+c2, d9, e7+e9
  FROM select4_t5, select4_t7, select4_t9, select4_t2
 WHERE (156=e7 OR 945=e7 OR 439=e7)
   AND d2 in (772,405,525,847,249)
   AND (c5=570 OR 44=c5)
   AND e9 in (844,486,388,239,263,127);

-- select4 1449
SELECT c3*431, a8+d6, c9+294, e6, a4+902
  FROM select4_t6, select4_t4, select4_t9, select4_t8, select4_t3
 WHERE b4 in (941,919,2)
   AND e8 in (421,487,310,729)
   AND d6 in (186,993,463,192,458,901,446)
   AND (429=a3 OR a3=262 OR 548=a3 OR 720=a3)
   AND a9=962;

-- select4 1472
SELECT b3, a7+753, c2, x5
  FROM select4_t5, select4_t2, select4_t7, select4_t3
 WHERE (a3=863 OR 364=a3 OR 651=a3 OR 376=a3)
   AND c5=b7
   AND e7 in (689,282,144,290,979,815)
   AND a2=863;

-- select4 1495
SELECT a8+b6, d3, c6, d9+243+d8
  FROM select4_t8, select4_t3, select4_t6, select4_t9
 WHERE a9 in (757,567,335,485,69,14,463)
   AND 617=e8
   AND (a3=457 OR 181=a3 OR 16=a3 OR 186=a3)
   AND 560=d6;

-- select4 1518
SELECT c6+d6, c9, d7, x8
  FROM select4_t6, select4_t8, select4_t9, select4_t7
 WHERE (e8=487 OR e8=392 OR e8=463 OR 203=e8)
   AND (e7=428 OR 851=e7 OR e7=7)
   AND c9 in (402,349,240,526,187)
   AND (956=d6 OR 647=d6 OR 667=d6 OR 664=d6);

-- select4 1541
SELECT b6+903, c8+598
  FROM select4_t8, select4_t6
 WHERE d6 in (197,734,493,846,613,974,500)
   AND e8=488;

-- select4 1564
SELECT a7, e1, d3+966+e1
  FROM select4_t3, select4_t7, select4_t1
 WHERE a1 in (862,521,88,380,477)
   AND 296=a3
   AND e7=156;

-- select4 1587
SELECT b4*625, e7+299+a4
  FROM select4_t4, select4_t7
 WHERE b4 in (593,323,551,986)
   AND e7 in (553,428,782,156,280,7,508);

-- select4 1610
SELECT a1, a9*493+c1, b6
  FROM select4_t9, select4_t6, select4_t1
 WHERE c9 in (923,273,469,90)
   AND a1=145
   AND d6 in (321,581,376,192,393,767);

-- select4 1633
SELECT b2+237, e4, e1+720, e5
  FROM select4_t2, select4_t1, select4_t4, select4_t5
 WHERE c5 in (844,805,31,18,697,140)
   AND b4 in (907,733,498,589,917,748,33,925)
   AND (879=a1 OR 963=a1)
   AND b2=818;

-- select4 1656
SELECT x1, d5+c5, d4*271, x9, c6*41+a1
  FROM select4_t9, select4_t6, select4_t5, select4_t1, select4_t4
 WHERE c5 in (934,598,585)
   AND d6 in (161,852,223,581,269,931,60)
   AND d9=b6
   AND a1 in (825,864,268,382,544,4,20)
   AND b4 in (708,261,901,331,627,826,86,907);

-- select4 1679
SELECT d5*80+d5, a1*190+b5, c7*53+e5, d9*375, b8+c7
  FROM select4_t5, select4_t7, select4_t1, select4_t8, select4_t9
 WHERE 761=e8
   AND a1=395
   AND e7=455
   AND c5=734
   AND b9=a8;

-- select4 1702
SELECT x8, e9+a3, a5+103+b9, c2*940+d2, c6, d3, c1*714+a6
  FROM select4_t5, select4_t2, select4_t9, select4_t8, select4_t6, select4_t1, select4_t3
 WHERE (a3=255 OR a3=306 OR 181=a3 OR a3=105)
   AND a1 in (461,963,451,931)
   AND c5=d3
   AND b2=220
   AND (355=d6 OR 767=d6)
   AND (833=e8 OR 488=e8)
   AND b9 in (759,410,19,525,456,19,827,2);

-- select4 1725
SELECT c3, e7+d2, a6+d4, d4, b1, a2+944, c8+a2, x5
  FROM select4_t7, select4_t2, select4_t5, select4_t3, select4_t8, select4_t4, select4_t6, select4_t1
 WHERE b4=721
   AND e7=903
   AND e8 in (221,485,149,933)
   AND 727=a3
   AND c5 in (894,545,437,799,855,989,941)
   AND a1 in (637,931,194,736,918,640,972)
   AND d2=260
   AND d6=d5;

-- select4 1748
SELECT d2+e2, b5*972, b9*130+e5
  FROM select4_t9, select4_t2, select4_t5
 WHERE c2 in (466,24,575,141,312)
   AND 158=c5
   AND 19=e9;

-- select4 1771
SELECT x7, b4+e7, b9*486
  FROM select4_t7, select4_t4, select4_t9
 WHERE b4=765
   AND d9=668
   AND 455=e7;

-- select4 1794
SELECT e1*573, a4+579+c1, b9*592, e6
  FROM select4_t9, select4_t6, select4_t1, select4_t4
 WHERE a1 in (276,445,746,767,637,674,88)
   AND (907=a9 OR 776=a9 OR a9=457 OR a9=776)
   AND b4 in (434,379,829,535)
   AND 488=d6;

-- select4 1817
SELECT x9, d2, b7+998, a8
  FROM select4_t7, select4_t2, select4_t9, select4_t8
 WHERE e8 in (273,411,442,233,296)
   AND (e7=154 OR 887=e7)
   AND c9=347
   AND b2=b7;

-- select4 1840
SELECT d7, d2+406, b4, x3, x6, e9, x8, e1+467
  FROM select4_t2, select4_t6, select4_t4, select4_t1, select4_t7, select4_t3, select4_t9, select4_t8
 WHERE b4=e6
   AND (283=a2 OR a2=898)
   AND d6=b9
   AND (e8=273 OR 635=e8)
   AND e9 in (944,954,672,799,19,944,383)
   AND a3 in (364,282,41,129,5,393,865)
   AND 562=e7
   AND a1 in (477,821,380,294,879,109,330);

-- select4 1863
SELECT a1*461, b8*628, d6, c2
  FROM select4_t2, select4_t6, select4_t8, select4_t1
 WHERE a1=189
   AND e8=46
   AND c2 in (925,878,179,282,746,692)
   AND 590=d6;

-- select4 1886
SELECT x4, x6, b3
  FROM select4_t4, select4_t3, select4_t6
 WHERE d6 in (405,271,846,885,647,66)
   AND 5=a3
   AND b4=407;

-- select4 1909
SELECT c1, x6, x8, x9, x5
  FROM select4_t5, select4_t6, select4_t8, select4_t9, select4_t1
 WHERE d6=e1
   AND a1=4
   AND e8 in (904,221,223,46,682,600,579,632)
   AND e9=860
   AND c5=855;

-- select4 1932
SELECT b1+408, d2+c1, c7, b4, e3
  FROM select4_t2, select4_t4, select4_t1, select4_t7, select4_t3
 WHERE b4 in (2,660,319,379,434,982,941,634)
   AND (b2=585 OR b2=35 OR 519=b2 OR 376=b2)
   AND 439=e7
   AND a1 in (825,330,280,866,678,732)
   AND a3=d4;

-- select4 1955
SELECT x8, a3, b7*840+e8, x4, d1+a4, c9+34
  FROM select4_t3, select4_t4, select4_t9, select4_t1, select4_t8, select4_t7
 WHERE b4 in (901,58,829,407,765,323)
   AND e8=495
   AND 827=e7
   AND a3 in (776,729,70)
   AND a1 in (52,382,109,544,898)
   AND 353=e9;

-- select4 1978
SELECT a8, c2, a4*696
  FROM select4_t2, select4_t4, select4_t8
 WHERE 586=e8
   AND b4=551
   AND e2 in (938,505,706,131,940);

-- select4 2001
SELECT b3+658+e8, c8+278+d8, e2+437+e8, x1
  FROM select4_t3, select4_t2, select4_t8, select4_t1
 WHERE a1 in (847,538,604,433)
   AND (c2=268 OR c2=830 OR c2=746 OR c2=823)
   AND 620=e8
   AND a3 in (98,262,16,70,364,818,548,145);

-- select4 2024
SELECT e1, x8, d9, c6, x2
  FROM select4_t6, select4_t2, select4_t9, select4_t1, select4_t8
 WHERE e2=b6
   AND a9 in (172,764,549,78,435,511,429)
   AND e8 in (646,349,620,305,846)
   AND d6 in (2,60,453,674)
   AND a1 in (544,538,643);

-- select4 2047
SELECT a2*101+b7, e7+d2, b4
  FROM select4_t7, select4_t2, select4_t4
 WHERE b4=e7
   AND e7=b4
   AND 93=a2;

-- select4 2070
SELECT b1*566, b9+328, a8
  FROM select4_t9, select4_t8, select4_t1
 WHERE e8=981
   AND (a1=754 OR 330=a1 OR 505=a1)
   AND e9 in (750,860,968,307,704,445,713,486);

-- select4 2093
SELECT e6+e3, x9, b4, a3+a7, b1+c4, x2, d7, c5*484+d3
  FROM select4_t9, select4_t3, select4_t6, select4_t7, select4_t2, select4_t1, select4_t5, select4_t4
 WHERE c9=c1
   AND 443=c5
   AND e7 in (827,605,120,127,144,508,215)
   AND 614=a3
   AND d2 in (892,772,86,547,621,537,873,46)
   AND 194=a1
   AND d6 in (807,578,797)
   AND b4 in (33,323,907,579);

-- select4 2116
SELECT e8, a6+332, d7+931
  FROM select4_t7, select4_t6, select4_t8
 WHERE d6 in (674,993,271,667,446)
   AND e7=624
   AND e8 in (947,233,548);

-- select4 2139
SELECT d5+30+b5, e7, d2*977, c4+11, b6
  FROM select4_t5, select4_t4, select4_t7, select4_t6, select4_t2
 WHERE b4 in (271,938,387,323,765,68,903,606)
   AND (e7=280 OR e7=884 OR 215=e7)
   AND (235=a2 OR 9=a2)
   AND (d6=734 OR d6=500)
   AND 915=c5;

-- select4 2162
SELECT x7, e2+d7, e1*593
  FROM select4_t2, select4_t1, select4_t7
 WHERE a1 in (299,499,732)
   AND e7=6
   AND d2=b1;

-- select4 2185
SELECT b2*686+b2, e7+841, x1
  FROM select4_t7, select4_t2, select4_t1
 WHERE d2 in (598,19,854,838)
   AND a1=a7
   AND e7=955;

-- select4 2208
SELECT e9, e4+990, x6, x8, d7+a6
  FROM select4_t6, select4_t9, select4_t4, select4_t7, select4_t8
 WHERE d9=d6
   AND d6 in (590,790,852,60)
   AND e8=46
   AND b4 in (907,802,644,826,476,357,184,924)
   AND (e7=689 OR e7=508 OR e7=884);

-- select4 2231
SELECT a5, d3, x7, a8
  FROM select4_t8, select4_t3, select4_t7, select4_t5
 WHERE (e7=862 OR e7=344 OR 976=e7 OR 462=e7)
   AND a3 in (803,751,594,614,829,129,378,306)
   AND e8 in (806,310,411,7,736,440,56,455)
   AND c5=18;

-- select4 2254
SELECT a3, x4, b7, c1+e3, a9+578+a7
  FROM select4_t4, select4_t9, select4_t1, select4_t3, select4_t7
 WHERE b9 in (178,821,848,832)
   AND a3 in (42,244,197,218,913)
   AND e7 in (27,562,508,983,587,561,288)
   AND a1=d4
   AND (175=b4 OR b4=33 OR 434=b4 OR 660=b4);

-- select4 2277
SELECT a9, c8+c6, x6, b5+896+e6, b3
  FROM select4_t3, select4_t6, select4_t9, select4_t5, select4_t8
 WHERE e9=251
   AND e8 in (809,233,175,488,411)
   AND c5 in (155,37,101,649,140,514)
   AND a3=c8
   AND d6 in (924,147,991,797,197,734);

-- select4 2300
SELECT e8, e6+952, d4, c2, a5, b9
  FROM select4_t5, select4_t6, select4_t4, select4_t2, select4_t9, select4_t8
 WHERE a9 in (297,891,962,41)
   AND e8 in (792,495,980,578,919,305)
   AND c5 in (155,485,147,12,747)
   AND (843=d2 OR 555=d2)
   AND b4 in (86,94,532,387,498,68,627,319)
   AND d6 in (689,674,66,186,321,286);

-- select4 2323
SELECT e1+c1, e9+772, e7
  FROM select4_t7, select4_t9, select4_t1
 WHERE (294=a1 OR 492=a1 OR 161=a1 OR 825=a1)
   AND 161=d9
   AND e7 in (904,562,462,144,976,301,503,970);

-- select4 2346
SELECT c6+756, x3, e5
  FROM select4_t6, select4_t3, select4_t5
 WHERE a3=341
   AND d6=561
   AND 3=c5;

-- select4 2369
SELECT a7+c7, b9+a5, b1+a9, b5, d6
  FROM select4_t6, select4_t5, select4_t9, select4_t7, select4_t1
 WHERE 13=b9
   AND d6 in (970,72,473,600,463,974)
   AND (210=c5 OR c5=941 OR 844=c5)
   AND 508=e7
   AND a1 in (866,61,492,609,810,829,544);

-- select4 2392
SELECT c5, x3, c6+765, x1, a9+d3, c4, x2, a7*520+a5
  FROM select4_t6, select4_t3, select4_t1, select4_t5, select4_t9, select4_t4, select4_t2, select4_t7
 WHERE a3 in (720,34,429,335,615,644)
   AND b4 in (721,589,826)
   AND d6 in (473,337,590,197)
   AND 854=e9
   AND c5 in (130,579,672,797,514,734)
   AND 584=a1
   AND e7 in (201,562,455)
   AND 812=b2;

-- select4 2415
SELECT b5+d5, a4, a8
  FROM select4_t5, select4_t8, select4_t4
 WHERE c5=299
   AND e8 in (56,586,881)
   AND 608=b4;

-- select4 2438
SELECT b8+b8, d4
  FROM select4_t4, select4_t8
 WHERE 802=b4
   AND e8=463;

-- select4 2461
SELECT c3+c7, e7+307, e6, d4+700+a8, b8+454, d5+733, a2
  FROM select4_t6, select4_t5, select4_t4, select4_t3, select4_t7, select4_t2, select4_t8
 WHERE c2 in (988,244,24,819,251,83,450,575)
   AND e8 in (512,56,548,179,617,806)
   AND (553=e7 OR 156=e7 OR e7=201 OR e7=971)
   AND d6=469
   AND b4 in (137,323,901,76)
   AND 162=a3
   AND c5 in (579,18,734,437);

-- select4 2484
SELECT a4, e7
  FROM select4_t7, select4_t4
 WHERE e7 in (587,462,422,356)
   AND b4 in (357,295,261,442);

-- select4 2507
SELECT a5, d8+463+d5, x4
  FROM select4_t5, select4_t4, select4_t8
 WHERE 2=b4
   AND (e8=881 OR e8=476)
   AND c5=818;

-- select4 2530
SELECT e8+518+c1, a5+902, b4+b8, x1, c6*290+c4, x3
  FROM select4_t1, select4_t8, select4_t4, select4_t5, select4_t6, select4_t3
 WHERE 797=c5
   AND b4=139
   AND e8=e1
   AND a1 in (776,61,821,477,864,538,337)
   AND (696=a3 OR 275=a3)
   AND d6 in (822,223,469,36,750,185,667);

-- select4 2553
SELECT b6+b1, d1+88, x9, d7
  FROM select4_t9, select4_t7, select4_t6, select4_t1
 WHERE d6=321
   AND d9 in (495,389,681,347,142,258)
   AND a1 in (754,283,363,880,963)
   AND e7 in (462,887,301,860,988);

-- select4 2576
SELECT x9, b1+e9, e5
  FROM select4_t1, select4_t9, select4_t5
 WHERE (c5=599 OR 544=c5 OR c5=147 OR 293=c5)
   AND b9=912
   AND a1=c5;

-- select4 2599
SELECT c5+e8, d4+393, x9, b3, a8+e3, c6
  FROM select4_t9, select4_t4, select4_t3, select4_t6, select4_t8, select4_t5
 WHERE c5 in (86,158,351,689,818)
   AND (d6=2 OR d6=196 OR d6=424 OR 185=d6)
   AND a3 in (971,245,265)
   AND e8 in (586,578,333)
   AND b9 in (171,688,456,880)
   AND b4 in (442,538,23,587,288,76,660,802);

-- select4 2622
SELECT c9+a9, e6
  FROM select4_t9, select4_t6
 WHERE (931=d6 OR 72=d6 OR d6=911 OR 613=d6)
   AND (548=a9 OR a9=251 OR a9=712 OR a9=776);

-- select4 2645
SELECT d9, c4, b1
  FROM select4_t9, select4_t4, select4_t1
 WHERE b4=551
   AND (258=a9 OR a9=474)
   AND a1=314;

-- select4 2668
SELECT x8, d1+332
  FROM select4_t8, select4_t1
 WHERE a1 in (604,552,591,380,640,505,213,637)
   AND (e8=242 OR 944=e8 OR 22=e8);

-- select4 2691
SELECT d3+c5, x5, c2+88, c4+309, d1
  FROM select4_t3, select4_t1, select4_t5, select4_t2, select4_t4
 WHERE (941=b4 OR b4=469)
   AND c5 in (299,27,924,152,936)
   AND b2 in (35,177,714,21,812,846,217)
   AND (500=a3 OR a3=697 OR 457=a3 OR a3=992)
   AND a1=e5;

-- select4 2714
SELECT d8+606, b7, c2+418
  FROM select4_t2, select4_t8, select4_t7
 WHERE (736=e8 OR e8=881 OR 349=e8)
   AND e7 in (976,844,782)
   AND e2 in (40,554,783);

-- select4 2737
SELECT b2, c8*582, e4, b7+731, a3*232, a5+748
  FROM select4_t4, select4_t3, select4_t8, select4_t5, select4_t2, select4_t7
 WHERE e8 in (431,421,579,617,242)
   AND e7=98
   AND b2 in (864,966,932,846)
   AND c5=936
   AND b4=551
   AND a3 in (396,353,995,135,777,303,234);

-- select4 2760
SELECT b9*198+b6, e4+15, x7, e6, b2*714, x3, x5
  FROM select4_t6, select4_t5, select4_t4, select4_t7, select4_t2, select4_t3, select4_t9
 WHERE 669=a2
   AND 664=d6
   AND (b4=986 OR 294=b4 OR b4=498 OR 961=b4)
   AND c5 in (72,147,545,585,844,924)
   AND (e7=815 OR 862=e7 OR 272=e7 OR 976=e7)
   AND c9 in (95,87,151,98,526)
   AND a3 in (720,829,98,892);

-- select4 2783
SELECT e2, c5+766, e1, d9, d4+913+d2, x3
  FROM select4_t1, select4_t5, select4_t2, select4_t3, select4_t4, select4_t9
 WHERE a3 in (335,608,992,282,576,818,347,952)
   AND b9 in (289,171,549,759,211,804,827)
   AND c5 in (27,844,668,729,187,625,545,697)
   AND d2 in (836,284,306,256,263,8,772,476)
   AND a1 in (604,707,746,445,767,337,76)
   AND b4=e3;

-- select4 2806
SELECT d5, c9+e5, e1*535+b9
  FROM select4_t1, select4_t9, select4_t5
 WHERE c9 in (151,323,696,923,767,180)
   AND c5 in (86,130,797,978,210,147,649)
   AND a1=294;

-- select4 2829
SELECT x2, e8
  FROM select4_t8, select4_t2
 WHERE e2=151
   AND 761=e8;

-- select5.test

-- select5 23
SELECT x49,x11,x27,x47,x17
  FROM select5_t11,select5_t49,select5_t47,select5_t17,select5_t27
 WHERE a27=b49
   AND b11=a49
   AND a47=9
   AND a11=b17
   AND a47=b27;

-- select5 46
SELECT x15,x53,x55,x62,x43,x20,x8
  FROM select5_t15,select5_t55,select5_t8,select5_t43,select5_t62,select5_t20,select5_t53
 WHERE b43=a20
   AND a43=b55
   AND a8=b20
   AND b15=a55
   AND a62=b8
   AND b62=a53
   AND a53=2;

-- select5 69
SELECT x20,x19,x35,x44,x31,x62,x57,x6,x30
  FROM select5_t57,select5_t19,select5_t6,select5_t44,select5_t30,select5_t35,select5_t31,select5_t62,select5_t20
 WHERE a6=b30
   AND b19=a44
   AND b57=a62
   AND a44=10
   AND a19=b62
   AND b20=a57
   AND a30=b35
   AND a20=b6
   AND b31=a35;

-- select5 92
SELECT x32,x34,x57,x11,x52,x51,x12,x47,x20,x38,x36
  FROM select5_t20,select5_t34,select5_t12,select5_t47,select5_t51,select5_t11,select5_t36,select5_t38,select5_t52,select5_t57,select5_t32
 WHERE a11=b32
   AND a12=b38
   AND a51=b57
   AND b11=a57
   AND a52=b47
   AND b36=a38
   AND b51=a36
   AND a34=b52
   AND a34=3
   AND a47=b12
   AND b20=a32;

-- select5 115
SELECT x41,x48,x16,x12,x26,x57,x14,x59,x20,x8,x51,x34,x25
  FROM select5_t51,select5_t14,select5_t57,select5_t16,select5_t26,select5_t59,select5_t41,select5_t25,select5_t34,select5_t48,select5_t12,select5_t20,select5_t8
 WHERE a26=b16
   AND b34=a59
   AND b51=a34
   AND a57=b12
   AND a20=6
   AND a12=b14
   AND b8=a20
   AND a8=b48
   AND a16=b57
   AND a51=b25
   AND a41=b26
   AND a48=b59
   AND a25=b41;

-- select5 138
SELECT x13,x62,x20,x41,x11,x1,x37,x61,x54,x6,x27,x34,x45,x4,x60
  FROM select5_t13,select5_t11,select5_t27,select5_t54,select5_t4,select5_t41,select5_t62,select5_t20,select5_t1,select5_t37,select5_t45,select5_t6,select5_t60,select5_t61,select5_t34
 WHERE a45=b37
   AND a27=b61
   AND b41=a62
   AND b20=a61
   AND a11=b4
   AND b45=a60
   AND a6=b60
   AND b1=a13
   AND b13=a54
   AND a4=b27
   AND a54=4
   AND b6=a41
   AND b34=a1
   AND a37=b11
   AND a34=b62;

-- select5 161
SELECT x3,x9,x54,x39,x7,x5,x21,x46,x51,x64,x4,x59,x41,x38,x14,x11,x29
  FROM select5_t38,select5_t11,select5_t46,select5_t29,select5_t59,select5_t5,select5_t21,select5_t54,select5_t4,select5_t64,select5_t41,select5_t3,select5_t7,select5_t14,select5_t51,select5_t39,select5_t9
 WHERE a9=b29
   AND a51=b38
   AND a11=b21
   AND a7=b41
   AND a54=10
   AND b59=a46
   AND b4=a21
   AND b14=a64
   AND a5=b7
   AND b3=a59
   AND a14=b9
   AND b64=a4
   AND b11=a38
   AND b51=a3
   AND b39=a54
   AND a39=b46
   AND a29=b5;

-- select5 184
SELECT x47,x36,x39,x20,x37,x8,x13,x40,x62,x35,x5,x24,x46,x45,x57,x31,x38,x25,x34
  FROM select5_t45,select5_t24,select5_t8,select5_t36,select5_t35,select5_t31,select5_t20,select5_t13,select5_t47,select5_t39,select5_t46,select5_t25,select5_t57,select5_t37,select5_t5,select5_t34,select5_t38,select5_t40,select5_t62
 WHERE b47=a39
   AND a47=b25
   AND b46=a57
   AND b57=a37
   AND b37=a34
   AND a38=b39
   AND b35=a25
   AND a46=b36
   AND b31=a8
   AND a40=6
   AND a35=b62
   AND b5=a20
   AND a31=b34
   AND a45=b20
   AND b38=a13
   AND a62=b45
   AND b13=a36
   AND a40=b24
   AND b8=a24;

-- select5 207
SELECT x55,x47,x16,x20,x5,x13,x60,x8,x37,x43,x27,x33,x45,x30,x57,x25,x10,x61,x48,x12,x56
  FROM select5_t55,select5_t27,select5_t37,select5_t60,select5_t48,select5_t20,select5_t10,select5_t16,select5_t13,select5_t30,select5_t45,select5_t8,select5_t12,select5_t57,select5_t43,select5_t33,select5_t25,select5_t47,select5_t56,select5_t5,select5_t61
 WHERE a13=b30
   AND b60=a55
   AND a33=4
   AND a45=b37
   AND a43=b47
   AND b56=a37
   AND a20=b10
   AND b20=a60
   AND b5=a56
   AND a16=b13
   AND b45=a47
   AND a61=b27
   AND a25=b57
   AND b16=a33
   AND a12=b61
   AND b43=a57
   AND b48=a10
   AND a5=b8
   AND b12=a30
   AND b55=a8
   AND a27=b25;

-- select5 230
SELECT x35,x47,x17,x27,x14,x38,x11,x21,x28,x22,x3,x54,x19,x44,x55,x30,x29,x31,x8,x7,x24,x4,x32
  FROM select5_t35,select5_t19,select5_t4,select5_t21,select5_t28,select5_t27,select5_t11,select5_t3,select5_t54,select5_t47,select5_t24,select5_t7,select5_t32,select5_t29,select5_t55,select5_t14,select5_t17,select5_t31,select5_t30,select5_t44,select5_t8,select5_t22,select5_t38
 WHERE a3=b7
   AND b29=a27
   AND a11=b30
   AND b24=a21
   AND a55=b35
   AND a14=9
   AND a24=b3
   AND b31=a44
   AND a38=b8
   AND a8=b32
   AND a28=b17
   AND a29=b38
   AND b55=a31
   AND b11=a35
   AND a4=b21
   AND b54=a7
   AND a30=b22
   AND a19=b4
   AND a14=b47
   AND a47=b44
   AND b19=a32
   AND a54=b28
   AND b27=a22;

-- select5 253
SELECT x63,x9,x33,x45,x56,x18,x32,x8,x39,x43,x31,x48,x58,x5,x51,x30,x17,x19,x62,x26,x4,x49,x25,x1,x40
  FROM select5_t49,select5_t33,select5_t39,select5_t48,select5_t56,select5_t9,select5_t5,select5_t40,select5_t51,select5_t45,select5_t4,select5_t32,select5_t58,select5_t25,select5_t8,select5_t30,select5_t1,select5_t43,select5_t19,select5_t17,select5_t63,select5_t18,select5_t31,select5_t62,select5_t26
 WHERE b40=a39
   AND a1=b63
   AND a18=b30
   AND b5=a19
   AND a49=b18
   AND a43=b31
   AND b1=a56
   AND b25=a32
   AND b17=a45
   AND a58=b8
   AND a48=b33
   AND a26=b51
   AND a17=b26
   AND a5=b4
   AND a43=10
   AND b48=a8
   AND a63=b58
   AND b45=a62
   AND b62=a31
   AND b49=a9
   AND b19=a33
   AND b39=a30
   AND b56=a25
   AND b32=a51
   AND b9=a4;

-- select5 276
SELECT x34,x10,x12,x16,x27,x64,x50,x54,x62,x23,x22,x53,x52,x5,x19,x6,x14,x4,x18,x3,x28,x60,x56,x58,x7,x46
  FROM select5_t64,select5_t16,select5_t28,select5_t34,select5_t58,select5_t3,select5_t4,select5_t7,select5_t62,select5_t22,select5_t19,select5_t14,select5_t10,select5_t12,select5_t60,select5_t18,select5_t6,select5_t46,select5_t52,select5_t50,select5_t27,select5_t56,select5_t23,select5_t53,select5_t54,select5_t5
 WHERE b7=a52
   AND a34=b22
   AND b53=a23
   AND b58=a56
   AND b3=a16
   AND a14=b6
   AND a64=b62
   AND a46=b10
   AND b60=a28
   AND a60=b12
   AND b27=a12
   AND a58=b54
   AND a7=b46
   AND a50=b34
   AND a10=b14
   AND a54=b4
   AND a16=1
   AND b50=a19
   AND b52=a62
   AND a4=b19
   AND a53=b56
   AND a27=b64
   AND a6=b18
   AND a22=b28
   AND a18=b5
   AND b23=a3;

-- select5 299
SELECT x13,x3,x11,x6,x61,x10,x29,x28,x1,x4,x47,x30,x19,x48,x50,x12,x16,x57,x22,x39,x36,x20,x31,x15,x55,x21,x64,x38
  FROM select5_t15,select5_t16,select5_t19,select5_t30,select5_t64,select5_t50,select5_t11,select5_t10,select5_t20,select5_t39,select5_t38,select5_t61,select5_t4,select5_t21,select5_t31,select5_t36,select5_t6,select5_t22,select5_t48,select5_t1,select5_t28,select5_t13,select5_t57,select5_t47,select5_t12,select5_t29,select5_t55,select5_t3
 WHERE a29=b30
   AND a47=b21
   AND a38=b61
   AND a30=b50
   AND a48=b39
   AND b4=a61
   AND b15=a50
   AND b48=a55
   AND a36=b6
   AND a3=b20
   AND b64=a39
   AND a6=b16
   AND a57=b10
   AND a11=b1
   AND a31=b13
   AND b57=a12
   AND a64=b47
   AND a22=1
   AND b12=a4
   AND a10=b29
   AND b38=a16
   AND a28=b3
   AND b11=a20
   AND a21=b31
   AND b28=a15
   AND b55=a22
   AND a13=b36
   AND a1=b19;

-- select5 322
SELECT x44,x61,x33,x64,x45,x48,x14,x53,x12,x22,x51,x16,x31,x43,x11,x9,x7,x55,x32,x23,x62,x52,x37,x3,x19,x59,x5,x49,x20,x29
  FROM select5_t20,select5_t19,select5_t44,select5_t3,select5_t32,select5_t16,select5_t29,select5_t23,select5_t61,select5_t64,select5_t55,select5_t48,select5_t31,select5_t59,select5_t52,select5_t62,select5_t11,select5_t22,select5_t45,select5_t37,select5_t33,select5_t9,select5_t7,select5_t14,select5_t43,select5_t51,select5_t53,select5_t49,select5_t5,select5_t12
 WHERE a29=b3
   AND b9=a33
   AND a55=b5
   AND a23=b31
   AND a62=b52
   AND a29=5
   AND b16=a44
   AND a43=b19
   AND b22=a3
   AND b59=a11
   AND b7=a32
   AND b45=a59
   AND b44=a9
   AND b37=a31
   AND b48=a64
   AND a52=b33
   AND b20=a12
   AND b32=a16
   AND a14=b61
   AND b43=a7
   AND b51=a5
   AND a22=b12
   AND a61=b53
   AND b23=a48
   AND b11=a51
   AND b55=a19
   AND a37=b14
   AND a49=b64
   AND b49=a20
   AND b62=a53;

-- select5 345
SELECT x23,x57,x9,x18,x6,x42,x34,x21,x43,x27,x48,x38,x35,x4,x19,x30,x54,x64,x50,x17,x37,x10,x11,x29,x8,x22,x20,x32,x46,x12,x14,x61
  FROM select5_t19,select5_t12,select5_t17,select5_t64,select5_t37,select5_t57,select5_t32,select5_t35,select5_t11,select5_t43,select5_t8,select5_t6,select5_t29,select5_t30,select5_t21,select5_t27,select5_t61,select5_t42,select5_t34,select5_t20,select5_t54,select5_t14,select5_t18,select5_t9,select5_t50,select5_t10,select5_t48,select5_t38,select5_t4,select5_t46,select5_t22,select5_t23
 WHERE b43=a29
   AND a64=b12
   AND b9=a17
   AND a19=b20
   AND a22=b6
   AND a14=b27
   AND b42=a30
   AND a42=b14
   AND b21=a27
   AND a50=b38
   AND a46=b30
   AND a6=b10
   AND a10=b37
   AND a35=b17
   AND a34=4
   AND b57=a32
   AND a54=b29
   AND b23=a4
   AND b19=a8
   AND a38=b46
   AND b22=a23
   AND b48=a12
   AND b18=a37
   AND a9=b32
   AND b8=a18
   AND a34=b4
   AND a21=b64
   AND a48=b35
   AND b11=a57
   AND b50=a43
   AND a61=b54
   AND a20=b61;

-- select5 368
SELECT x13,x23,x6,x39,x22,x40,x16,x2,x27,x25,x9,x8,x56,x60,x11,x48,x28,x42,x7,x19,x5,x55,x20,x44,x18,x51,x36,x34,x38,x52,x64,x14,x3,x37
  FROM select5_t22,select5_t34,select5_t39,select5_t37,select5_t44,select5_t56,select5_t48,select5_t42,select5_t16,select5_t38,select5_t55,select5_t51,select5_t14,select5_t19,select5_t40,select5_t52,select5_t7,select5_t60,select5_t3,select5_t9,select5_t27,select5_t5,select5_t6,select5_t2,select5_t18,select5_t8,select5_t64,select5_t20,select5_t36,select5_t25,select5_t23,select5_t13,select5_t11,select5_t28
 WHERE a18=b44
   AND a11=b2
   AND a34=b28
   AND b40=a2
   AND b25=a38
   AND b5=a40
   AND a16=b27
   AND a7=b6
   AND b60=a20
   AND a13=b48
   AND a9=b51
   AND a55=b3
   AND a64=b13
   AND a8=b14
   AND a44=b7
   AND b39=a56
   AND a39=b52
   AND a60=b38
   AND a52=b23
   AND a48=b8
   AND a28=b20
   AND b37=a6
   AND a37=b34
   AND a51=b19
   AND a14=b56
   AND a5=b9
   AND b16=a25
   AND a42=b36
   AND b55=a27
   AND a11=4
   AND a3=b22
   AND b42=a23
   AND b18=a19
   AND b64=a22;

-- select5 391
SELECT x43,x31,x10,x8,x24,x13,x17,x53,x38,x52,x25,x2,x16,x47,x33,x18,x45,x57,x9,x3,x49,x46,x15,x55,x44,x34,x35,x56,x7,x4,x20,x36,x27,x42,x14,x1
  FROM select5_t15,select5_t56,select5_t18,select5_t14,select5_t43,select5_t4,select5_t1,select5_t25,select5_t31,select5_t49,select5_t27,select5_t33,select5_t52,select5_t17,select5_t20,select5_t42,select5_t55,select5_t34,select5_t8,select5_t9,select5_t7,select5_t46,select5_t53,select5_t38,select5_t3,select5_t13,select5_t45,select5_t16,select5_t24,select5_t10,select5_t47,select5_t2,select5_t35,select5_t36,select5_t57,select5_t44
 WHERE b57=a9
   AND b53=a31
   AND b52=a1
   AND a47=b46
   AND b16=a52
   AND a7=b38
   AND b2=a56
   AND b17=a42
   AND b55=a33
   AND a57=b7
   AND b24=a4
   AND a17=b25
   AND a27=b49
   AND b35=a14
   AND a13=b34
   AND b31=a55
   AND a15=b47
   AND a46=b18
   AND b27=a2
   AND a36=b1
   AND b13=a43
   AND b42=a44
   AND b14=a25
   AND a49=b20
   AND a36=4
   AND b3=a34
   AND b9=a3
   AND a35=b8
   AND a45=b4
   AND b44=a10
   AND a24=b56
   AND a18=b10
   AND b15=a53
   AND b43=a16
   AND a8=b45
   AND b33=a38;

-- select5 414
SELECT x1,x26,x3,x38,x50,x59,x44,x8,x52,x63,x35,x20,x49,x42,x2,x22,x29,x5,x11,x19,x27,x43,x4,x40,x9,x34,x18,x39,x56,x13,x54,x51,x23,x41,x28,x57,x48,x46
  FROM select5_t23,select5_t59,select5_t49,select5_t38,select5_t52,select5_t34,select5_t43,select5_t9,select5_t13,select5_t5,select5_t28,select5_t39,select5_t63,select5_t20,select5_t57,select5_t3,select5_t44,select5_t29,select5_t22,select5_t41,select5_t18,select5_t4,select5_t51,select5_t48,select5_t54,select5_t1,select5_t40,select5_t2,select5_t46,select5_t27,select5_t11,select5_t56,select5_t19,select5_t26,select5_t50,select5_t42,select5_t35,select5_t8
 WHERE a29=b11
   AND b13=a38
   AND b38=a2
   AND b27=a46
   AND a28=b52
   AND a42=b34
   AND a27=b2
   AND a1=b46
   AND a56=b51
   AND a49=b29
   AND b26=a44
   AND b63=a20
   AND b28=a5
   AND a43=b3
   AND a57=b22
   AND a19=b42
   AND b44=a39
   AND b9=a8
   AND b48=a40
   AND a11=b18
   AND a9=b40
   AND a52=b19
   AND b54=a3
   AND a63=b23
   AND a43=4
   AND a50=b39
   AND b56=a13
   AND a35=b57
   AND a26=b59
   AND b35=a48
   AND a54=b8
   AND b4=a18
   AND a59=b20
   AND a23=b41
   AND a22=b5
   AND a4=b1
   AND a34=b50
   AND a41=b49;

-- select5 437
SELECT x7,x12,x42,x26,x4,x19,x57,x32,x36,x48,x39,x34,x44,x17,x3,x49,x8,x46,x2,x31,x9,x56,x6,x29,x40,x51,x37,x55,x22,x16,x58,x27,x45,x18,x5,x53,x15,x47,x10,x30
  FROM select5_t16,select5_t44,select5_t6,select5_t49,select5_t32,select5_t51,select5_t27,select5_t29,select5_t19,select5_t58,select5_t45,select5_t12,select5_t36,select5_t10,select5_t47,select5_t8,select5_t34,select5_t7,select5_t39,select5_t37,select5_t40,select5_t4,select5_t9,select5_t31,select5_t46,select5_t2,select5_t3,select5_t26,select5_t56,select5_t53,select5_t17,select5_t42,select5_t22,select5_t55,select5_t48,select5_t57,select5_t30,select5_t15,select5_t18,select5_t5
 WHERE b45=a26
   AND a55=b56
   AND b8=a16
   AND b10=a7
   AND b34=a46
   AND b19=a18
   AND b26=a51
   AND b7=a39
   AND a12=b48
   AND b46=a2
   AND b5=a10
   AND b16=a48
   AND b12=a30
   AND a34=b47
   AND b22=a31
   AND a27=b53
   AND b44=a29
   AND a40=b3
   AND a47=b30
   AND a58=b27
   AND a8=b58
   AND a42=b17
   AND a32=b39
   AND b4=a22
   AND a37=b40
   AND b2=a36
   AND b55=a19
   AND b36=a9
   AND a17=b37
   AND b49=a57
   AND b42=a5
   AND a53=b57
   AND a56=b6
   AND a31=9
   AND a4=b51
   AND b29=a3
   AND b15=a44
   AND b32=a45
   AND b9=a15
   AND a49=b18;

-- select5 460
SELECT x21,x34,x50,x64,x36,x57,x2,x9,x41,x63,x33,x53,x37,x20,x35,x30,x44,x52,x13,x12,x14,x3,x28,x62,x43,x1,x5,x26,x51,x40,x42,x7,x10,x6,x29,x46,x55,x38,x18,x32,x15,x27
  FROM select5_t12,select5_t7,select5_t52,select5_t37,select5_t6,select5_t14,select5_t51,select5_t18,select5_t33,select5_t28,select5_t13,select5_t43,select5_t3,select5_t2,select5_t42,select5_t34,select5_t53,select5_t63,select5_t21,select5_t44,select5_t9,select5_t27,select5_t35,select5_t38,select5_t20,select5_t1,select5_t26,select5_t62,select5_t46,select5_t55,select5_t41,select5_t57,select5_t64,select5_t50,select5_t40,select5_t5,select5_t10,select5_t15,select5_t36,select5_t29,select5_t32,select5_t30
 WHERE a53=b46
   AND b7=a51
   AND b53=a20
   AND b40=a18
   AND a26=b27
   AND a1=b55
   AND a7=b2
   AND a9=b28
   AND a29=b36
   AND a35=b5
   AND a6=b30
   AND b3=a41
   AND b29=a3
   AND a40=b52
   AND a34=b37
   AND b43=a10
   AND b50=a57
   AND a42=5
   AND b26=a30
   AND a15=b62
   AND b14=a27
   AND a46=b35
   AND b41=a37
   AND a43=b44
   AND b32=a14
   AND b63=a33
   AND b20=a44
   AND a21=b33
   AND a63=b6
   AND a52=b51
   AND b57=a64
   AND b21=a2
   AND a32=b64
   AND a50=b10
   AND b12=a55
   AND b13=a42
   AND a12=b18
   AND b15=a36
   AND a13=b38
   AND b34=a28
   AND a5=b9
   AND a38=b1;

-- select5 483
SELECT x62,x38,x47,x43,x58,x50,x26,x55,x45,x25,x44,x6,x46,x23,x39,x35,x2,x18,x28,x15,x8,x29,x20,x37,x40,x49,x31,x5,x41,x17,x32,x13,x21,x1,x12,x61,x54,x30,x33,x51,x4,x60,x16,x14
  FROM select5_t35,select5_t32,select5_t62,select5_t18,select5_t51,select5_t50,select5_t29,select5_t39,select5_t14,select5_t17,select5_t60,select5_t30,select5_t15,select5_t43,select5_t2,select5_t55,select5_t31,select5_t8,select5_t16,select5_t37,select5_t33,select5_t46,select5_t61,select5_t58,select5_t26,select5_t5,select5_t6,select5_t44,select5_t38,select5_t12,select5_t47,select5_t1,select5_t23,select5_t25,select5_t41,select5_t4,select5_t21,select5_t45,select5_t40,select5_t54,select5_t13,select5_t49,select5_t20,select5_t28
 WHERE a29=b12
   AND b23=a37
   AND a33=b31
   AND b38=a46
   AND b25=a21
   AND b46=a51
   AND b5=a15
   AND b58=a50
   AND b1=a62
   AND a30=b54
   AND b33=a54
   AND a41=b45
   AND a6=b16
   AND b15=a13
   AND b17=a31
   AND b20=a45
   AND a55=b44
   AND a32=b21
   AND b50=a17
   AND a20=b37
   AND b41=a14
   AND b6=a25
   AND b30=a39
   AND b28=a26
   AND a35=9
   AND b40=a5
   AND a8=b61
   AND a58=b4
   AND a2=b29
   AND b39=a61
   AND b8=a35
   AND a47=b49
   AND a23=b2
   AND b60=a49
   AND b13=a28
   AND a44=b26
   AND a12=b18
   AND a16=b14
   AND a43=b55
   AND b62=a18
   AND a38=b43
   AND a1=b47
   AND b51=a4
   AND a40=b32;

-- select5 506
SELECT x39,x46,x23,x21,x2,x64,x59,x32,x22,x62,x17,x60,x5,x41,x58,x44,x27,x54,x13,x4,x12,x24,x36,x9,x14,x45,x53,x50,x33,x63,x28,x38,x7,x10,x30,x1,x61,x31,x29,x48,x15,x42,x37,x34,x3,x26
  FROM select5_t22,select5_t13,select5_t2,select5_t41,select5_t42,select5_t23,select5_t61,select5_t50,select5_t30,select5_t62,select5_t17,select5_t59,select5_t37,select5_t7,select5_t63,select5_t64,select5_t36,select5_t4,select5_t60,select5_t15,select5_t21,select5_t27,select5_t33,select5_t3,select5_t24,select5_t32,select5_t34,select5_t44,select5_t46,select5_t9,select5_t14,select5_t53,select5_t39,select5_t26,select5_t38,select5_t12,select5_t48,select5_t10,select5_t1,select5_t5,select5_t31,select5_t45,select5_t54,select5_t29,select5_t58,select5_t28
 WHERE b58=a53
   AND b53=a24
   AND b27=a63
   AND b28=a15
   AND a4=b34
   AND a14=b48
   AND a54=b61
   AND a44=b37
   AND b17=a12
   AND a5=b23
   AND b44=a17
   AND a3=b50
   AND b54=a1
   AND a39=b14
   AND b29=a46
   AND b45=a30
   AND a13=b62
   AND b59=a23
   AND a2=b12
   AND b32=a37
   AND b1=a34
   AND a59=b3
   AND b26=a22
   AND b21=a27
   AND a26=b39
   AND a36=b15
   AND a21=b60
   AND b22=a64
   AND b33=a7
   AND b31=a42
   AND b5=a41
   AND a45=b38
   AND b7=a58
   AND a9=b63
   AND b30=a33
   AND a28=b24
   AND b13=a29
   AND b46=a61
   AND a32=b36
   AND a50=b10
   AND a2=4
   AND a60=b4
   AND a48=b41
   AND b9=a38
   AND a31=b64
   AND b42=a62;

-- select5 529
SELECT x33,x8,x47,x30,x17,x39,x37,x9,x1,x7,x12,x29,x27,x50,x22,x44,x45,x31,x16,x15,x18,x62,x60,x6,x36,x11,x42,x58,x52,x56,x46,x49,x57,x21,x55,x19,x20,x2,x64,x10,x3,x43,x13,x25,x24,x4,x51,x41
  FROM select5_t45,select5_t18,select5_t47,select5_t58,select5_t24,select5_t49,select5_t12,select5_t29,select5_t7,select5_t43,select5_t33,select5_t10,select5_t21,select5_t1,select5_t36,select5_t60,select5_t44,select5_t15,select5_t52,select5_t20,select5_t62,select5_t17,select5_t42,select5_t57,select5_t11,select5_t3,select5_t37,select5_t30,select5_t8,select5_t55,select5_t19,select5_t16,select5_t22,select5_t41,select5_t27,select5_t51,select5_t13,select5_t6,select5_t25,select5_t46,select5_t56,select5_t4,select5_t2,select5_t50,select5_t9,select5_t64,select5_t39,select5_t31
 WHERE a31=b39
   AND a30=b41
   AND a60=b31
   AND b58=a52
   AND a22=b57
   AND a8=b36
   AND a11=b62
   AND b24=a51
   AND b19=a7
   AND b55=a47
   AND a58=b3
   AND a64=b50
   AND a3=b56
   AND a27=9
   AND a46=b33
   AND a13=b46
   AND a29=b9
   AND b37=a20
   AND b18=a43
   AND a4=b22
   AND a56=b29
   AND a18=b13
   AND b6=a39
   AND b15=a50
   AND b44=a1
   AND a36=b49
   AND a45=b8
   AND b45=a10
   AND a2=b43
   AND b4=a24
   AND a25=b42
   AND b51=a16
   AND b21=a33
   AND a17=b60
   AND b17=a44
   AND a15=b47
   AND a62=b16
   AND b52=a6
   AND a37=b10
   AND a57=b30
   AND a27=b1
   AND a41=b64
   AND b20=a42
   AND a55=b2
   AND b25=a12
   AND a49=b7
   AND a9=b11
   AND b12=a21;

-- select5 552
SELECT x1,x43,x21,x24,x55,x31,x7,x29,x50,x27,x19,x37,x23,x58,x8,x53,x10,x36,x35,x64,x49,x59,x40,x11,x47,x60,x42,x30,x5,x34,x15,x38,x3,x26,x20,x52,x51,x9,x48,x16,x61,x63,x25,x28,x18,x12,x62,x6,x46
  FROM select5_t19,select5_t46,select5_t64,select5_t6,select5_t35,select5_t16,select5_t53,select5_t36,select5_t1,select5_t61,select5_t31,select5_t9,select5_t40,select5_t37,select5_t18,select5_t62,select5_t27,select5_t49,select5_t60,select5_t51,select5_t10,select5_t59,select5_t29,select5_t3,select5_t34,select5_t48,select5_t52,select5_t15,select5_t12,select5_t50,select5_t25,select5_t30,select5_t38,select5_t23,select5_t11,select5_t24,select5_t8,select5_t63,select5_t55,select5_t43,select5_t47,select5_t58,select5_t21,select5_t20,select5_t42,select5_t28,select5_t5,select5_t7,select5_t26
 WHERE b50=a49
   AND b15=a29
   AND b48=a46
   AND a60=b59
   AND a26=b46
   AND b5=a43
   AND a20=b60
   AND b24=a8
   AND b42=a55
   AND a25=b1
   AND a50=b31
   AND a35=b16
   AND a47=b6
   AND a34=b18
   AND a1=b36
   AND b25=a63
   AND a11=b49
   AND a10=b43
   AND a27=b20
   AND a31=b61
   AND b47=a38
   AND a36=b19
   AND b27=a52
   AND b37=a23
   AND a53=b58
   AND b40=a18
   AND a37=b7
   AND a62=b52
   AND b9=a21
   AND b23=a58
   AND b62=a7
   AND a48=b35
   AND b26=a6
   AND a59=b21
   AND b10=a24
   AND b11=a19
   AND a28=b55
   AND a5=b63
   AND a38=3
   AND b8=a16
   AND b12=a61
   AND a30=b28
   AND a9=b29
   AND b51=a64
   AND a15=b3
   AND b30=a51
   AND a42=b53
   AND b34=a12
   AND a40=b64;

-- select5 575
SELECT x45,x13,x44,x4,x11,x33,x50,x63,x20,x43,x18,x57,x7,x32,x25,x40,x21,x5,x29,x6,x8,x27,x24,x22,x9,x61,x30,x56,x41,x16,x34,x53,x62,x12,x54,x60,x35,x28,x17,x59,x23,x46,x47,x39,x2,x26,x37,x19,x42,x36,x51
  FROM select5_t34,select5_t8,select5_t11,select5_t33,select5_t39,select5_t26,select5_t24,select5_t60,select5_t6,select5_t25,select5_t16,select5_t4,select5_t51,select5_t18,select5_t54,select5_t13,select5_t43,select5_t35,select5_t47,select5_t59,select5_t61,select5_t27,select5_t41,select5_t44,select5_t28,select5_t50,select5_t20,select5_t36,select5_t32,select5_t19,select5_t2,select5_t46,select5_t57,select5_t40,select5_t9,select5_t22,select5_t63,select5_t5,select5_t45,select5_t17,select5_t29,select5_t62,select5_t53,select5_t7,select5_t23,select5_t56,select5_t42,select5_t21,select5_t37,select5_t30,select5_t12
 WHERE a63=b35
   AND a34=b4
   AND b27=a47
   AND b11=a26
   AND b34=a60
   AND b16=a39
   AND b6=a30
   AND a7=b8
   AND b25=a54
   AND b63=a46
   AND b32=a36
   AND b50=a42
   AND b22=a45
   AND b37=a21
   AND a57=b60
   AND a29=b42
   AND a19=b7
   AND b61=a50
   AND a13=b28
   AND a12=b54
   AND a40=b43
   AND a37=b46
   AND a56=b41
   AND a18=b53
   AND a32=b2
   AND a6=b26
   AND b24=a8
   AND a12=10
   AND b9=a17
   AND b59=a44
   AND b18=a22
   AND b23=a53
   AND b17=a61
   AND b57=a51
   AND b21=a27
   AND b29=a25
   AND a4=b19
   AND a41=b39
   AND b62=a28
   AND b36=a5
   AND a43=b13
   AND a23=b20
   AND a11=b5
   AND b44=a20
   AND b40=a16
   AND b51=a2
   AND a9=b30
   AND a62=b47
   AND b33=a59
   AND a24=b45
   AND b56=a33;

-- select5 598
SELECT x47,x40,x16,x34,x58,x56,x22,x18,x25,x63,x23,x35,x24,x49,x9,x10,x37,x15,x38,x45,x30,x1,x27,x29,x2,x36,x54,x44,x50,x17,x31,x43,x55,x28,x61,x6,x8,x21,x64,x33,x7,x41,x51,x52,x53,x11,x14,x59,x19,x57,x4,x39,x48
  FROM select5_t40,select5_t63,select5_t35,select5_t7,select5_t1,select5_t39,select5_t47,select5_t2,select5_t4,select5_t59,select5_t17,select5_t19,select5_t41,select5_t61,select5_t48,select5_t23,select5_t36,select5_t18,select5_t49,select5_t37,select5_t44,select5_t27,select5_t29,select5_t58,select5_t10,select5_t14,select5_t55,select5_t53,select5_t45,select5_t50,select5_t9,select5_t25,select5_t64,select5_t6,select5_t52,select5_t30,select5_t56,select5_t28,select5_t31,select5_t51,select5_t24,select5_t57,select5_t43,select5_t34,select5_t22,select5_t38,select5_t15,select5_t8,select5_t21,select5_t54,select5_t11,select5_t16,select5_t33
 WHERE b14=a61
   AND a63=b16
   AND a44=b2
   AND a21=b64
   AND b45=a48
   AND a28=b7
   AND a24=b47
   AND a25=6
   AND a17=b56
   AND a19=b37
   AND a27=b31
   AND b35=a14
   AND b51=a43
   AND b49=a47
   AND b44=a41
   AND b40=a4
   AND b30=a52
   AND b28=a2
   AND b17=a22
   AND a57=b27
   AND b39=a40
   AND a39=b34
   AND a10=b43
   AND b33=a59
   AND b57=a38
   AND b53=a31
   AND a7=b4
   AND a34=b19
   AND b11=a45
   AND a54=b23
   AND b41=a51
   AND a30=b54
   AND a55=b58
   AND b55=a9
   AND a16=b24
   AND a23=b59
   AND b29=a6
   AND b8=a49
   AND a33=b21
   AND a37=b36
   AND a35=b15
   AND a8=b1
   AND b10=a58
   AND a11=b22
   AND b63=a56
   AND b18=a29
   AND b9=a53
   AND a64=b48
   AND b52=a15
   AND b61=a36
   AND a50=b38
   AND a18=b50
   AND b6=a25;

-- select5 621
SELECT x31,x14,x3,x11,x41,x50,x2,x55,x33,x64,x46,x56,x17,x45,x61,x21,x4,x23,x36,x38,x13,x57,x43,x51,x63,x5,x25,x26,x53,x9,x58,x37,x10,x54,x28,x8,x30,x19,x29,x27,x52,x6,x35,x22,x62,x34,x15,x12,x44,x47,x20,x24,x42,x1,x60
  FROM select5_t31,select5_t11,select5_t1,select5_t55,select5_t14,select5_t45,select5_t50,select5_t58,select5_t13,select5_t27,select5_t41,select5_t33,select5_t43,select5_t44,select5_t61,select5_t53,select5_t24,select5_t26,select5_t5,select5_t57,select5_t19,select5_t64,select5_t15,select5_t46,select5_t63,select5_t34,select5_t62,select5_t2,select5_t60,select5_t29,select5_t9,select5_t4,select5_t17,select5_t35,select5_t28,select5_t6,select5_t38,select5_t3,select5_t23,select5_t20,select5_t37,select5_t51,select5_t10,select5_t8,select5_t12,select5_t36,select5_t21,select5_t25,select5_t52,select5_t56,select5_t47,select5_t42,select5_t54,select5_t22,select5_t30
 WHERE a60=b42
   AND a35=b61
   AND b20=a43
   AND b24=a11
   AND a58=b31
   AND b51=a34
   AND b3=a54
   AND b5=a24
   AND b17=a19
   AND b29=a50
   AND a12=b13
   AND b54=a42
   AND a2=b56
   AND a51=b23
   AND a31=b25
   AND b27=a36
   AND a4=b41
   AND b11=a55
   AND a17=b50
   AND a47=b19
   AND a56=b43
   AND b53=a15
   AND a8=b62
   AND a9=b58
   AND a14=b63
   AND b37=a23
   AND a30=b28
   AND b6=a63
   AND b57=a10
   AND a25=b21
   AND b9=a22
   AND b26=a57
   AND b12=a28
   AND b4=a33
   AND b1=a64
   AND a45=b30
   AND b55=a53
   AND b33=a61
   AND b14=a20
   AND a44=3
   AND b38=a21
   AND b10=a5
   AND a6=b22
   AND b2=a37
   AND b35=a44
   AND a52=b34
   AND a41=b36
   AND b52=a1
   AND a3=b8
   AND a13=b47
   AND a62=b64
   AND a26=b46
   AND b15=a38
   AND a27=b45
   AND a29=b60;

-- select5 644
SELECT x2,x21,x34,x22,x53,x15,x51,x25,x54,x23,x4,x44,x26,x43,x14,x60,x40,x46,x62,x27,x19,x7,x39,x18,x45,x38,x49,x33,x35,x1,x31,x63,x12,x20,x10,x11,x3,x8,x58,x5,x24,x64,x59,x13,x41,x52,x30,x42,x36,x55,x57,x61,x56,x48,x6,x29,x50
  FROM select5_t55,select5_t41,select5_t42,select5_t49,select5_t35,select5_t24,select5_t15,select5_t44,select5_t4,select5_t27,select5_t60,select5_t21,select5_t20,select5_t57,select5_t10,select5_t26,select5_t51,select5_t11,select5_t5,select5_t38,select5_t39,select5_t19,select5_t29,select5_t54,select5_t64,select5_t61,select5_t43,select5_t1,select5_t56,select5_t12,select5_t63,select5_t8,select5_t50,select5_t52,select5_t7,select5_t45,select5_t36,select5_t58,select5_t40,select5_t30,select5_t22,select5_t23,select5_t31,select5_t2,select5_t18,select5_t34,select5_t25,select5_t59,select5_t14,select5_t6,select5_t48,select5_t13,select5_t62,select5_t33,select5_t53,select5_t46,select5_t3
 WHERE b38=a63
   AND b3=a55
   AND b30=a54
   AND b31=a18
   AND a24=b1
   AND b52=a44
   AND a52=b24
   AND b33=a38
   AND a34=b18
   AND a39=b44
   AND a5=b23
   AND a49=b26
   AND a1=b56
   AND a57=b22
   AND b51=a58
   AND a29=b58
   AND b36=a59
   AND a2=b39
   AND b6=a7
   AND a15=b4
   AND b49=a11
   AND b29=a23
   AND a21=b7
   AND a60=b45
   AND a41=b57
   AND b12=a14
   AND b60=a26
   AND b2=a33
   AND a25=b11
   AND b61=a46
   AND a61=b21
   AND b25=a43
   AND b20=a48
   AND b46=a12
   AND b43=a53
   AND a64=2
   AND a35=b10
   AND a6=b40
   AND b59=a64
   AND a56=b19
   AND a36=b15
   AND b35=a19
   AND a13=b27
   AND a10=b5
   AND b14=a3
   AND a51=b53
   AND b41=a8
   AND b54=a20
   AND b48=a62
   AND b42=a22
   AND a50=b13
   AND b50=a4
   AND b8=a30
   AND b63=a27
   AND a40=b62
   AND a45=b34
   AND a31=b55;

-- select5 667
SELECT x64,x7,x36,x33,x8,x58,x5,x4,x38,x48,x25,x46,x44,x30,x6,x16,x47,x56,x54,x41,x43,x3,x60,x13,x22,x9,x59,x18,x19,x34,x50,x28,x53,x26,x27,x23,x63,x40,x20,x12,x11,x42,x10,x32,x49,x39,x51,x37,x1,x29,x62,x15,x52,x17,x61,x55,x57,x14,x2
  FROM select5_t13,select5_t6,select5_t47,select5_t61,select5_t29,select5_t27,select5_t41,select5_t40,select5_t32,select5_t19,select5_t5,select5_t33,select5_t34,select5_t57,select5_t62,select5_t22,select5_t20,select5_t8,select5_t16,select5_t50,select5_t64,select5_t46,select5_t43,select5_t2,select5_t15,select5_t37,select5_t26,select5_t60,select5_t38,select5_t55,select5_t54,select5_t3,select5_t11,select5_t9,select5_t18,select5_t39,select5_t59,select5_t14,select5_t48,select5_t30,select5_t7,select5_t17,select5_t1,select5_t42,select5_t49,select5_t36,select5_t52,select5_t12,select5_t28,select5_t53,select5_t10,select5_t25,select5_t4,select5_t44,select5_t56,select5_t51,select5_t63,select5_t23,select5_t58
 WHERE b51=a12
   AND b18=a44
   AND a52=b38
   AND a23=b10
   AND b4=a3
   AND b6=a36
   AND b16=a20
   AND a49=b48
   AND a13=b49
   AND b2=a64
   AND a29=b61
   AND b28=a33
   AND a9=b13
   AND a22=b55
   AND b17=a10
   AND b60=a6
   AND b7=a47
   AND a4=b53
   AND a48=b3
   AND a8=b63
   AND a42=b58
   AND b33=a27
   AND a61=b12
   AND a28=b15
   AND a30=b47
   AND a38=b64
   AND a32=b30
   AND a54=b40
   AND a25=b52
   AND b29=a37
   AND b42=a50
   AND a11=2
   AND b20=a57
   AND b44=a43
   AND b41=a7
   AND a17=b39
   AND a56=b8
   AND a62=b14
   AND a2=b59
   AND a41=b36
   AND a39=b54
   AND a5=b34
   AND b46=a63
   AND a19=b26
   AND b43=a46
   AND a15=b22
   AND b32=a53
   AND a58=b57
   AND b27=a1
   AND b5=a18
   AND b25=a40
   AND a60=b62
   AND a26=b50
   AND a14=b23
   AND b1=a34
   AND b19=a55
   AND a51=b56
   AND b37=a11
   AND a16=b9;

-- select5 690
SELECT x26,x15,x30,x33,x5,x42,x4,x40,x52,x53,x58,x55,x64,x21,x35,x54,x61,x24,x19,x2,x59,x34,x1,x8,x16,x41,x57,x49,x11,x38,x12,x56,x17,x29,x37,x32,x18,x44,x27,x39,x48,x45,x47,x20,x50,x3,x62,x7,x13,x36,x46,x6,x23,x25,x60,x9,x22,x14,x10,x43,x63
  FROM select5_t41,select5_t62,select5_t47,select5_t33,select5_t20,select5_t11,select5_t23,select5_t63,select5_t26,select5_t34,select5_t22,select5_t64,select5_t24,select5_t13,select5_t49,select5_t46,select5_t16,select5_t56,select5_t12,select5_t42,select5_t61,select5_t32,select5_t44,select5_t30,select5_t2,select5_t17,select5_t27,select5_t53,select5_t29,select5_t57,select5_t10,select5_t58,select5_t7,select5_t3,select5_t9,select5_t48,select5_t19,select5_t55,select5_t59,select5_t35,select5_t18,select5_t37,select5_t14,select5_t25,select5_t8,select5_t43,select5_t39,select5_t38,select5_t54,select5_t60,select5_t15,select5_t21,select5_t52,select5_t40,select5_t36,select5_t50,select5_t45,select5_t5,select5_t1,select5_t4,select5_t6
 WHERE a33=b48
   AND a47=b2
   AND a61=b50
   AND a52=b40
   AND b56=a45
   AND b60=a23
   AND a13=b41
   AND b9=a62
   AND b6=a18
   AND b55=a42
   AND a55=b63
   AND b61=a22
   AND a36=b42
   AND a15=b45
   AND b4=a14
   AND b29=a21
   AND b52=a27
   AND a64=b12
   AND b23=a29
   AND b22=a2
   AND b15=a24
   AND b8=a10
   AND b39=a37
   AND b5=a58
   AND a26=b30
   AND b21=a34
   AND a53=b46
   AND b27=a25
   AND a8=b43
   AND a6=b62
   AND b57=a59
   AND b58=a41
   AND a48=b25
   AND b38=a49
   AND a46=b19
   AND a20=b3
   AND a39=b1
   AND a43=b16
   AND b34=a12
   AND b53=a57
   AND a38=b20
   AND a50=b11
   AND a9=b14
   AND b49=a60
   AND a40=b64
   AND b47=a7
   AND b44=a35
   AND a30=b59
   AND a26=1
   AND b10=a3
   AND b35=a54
   AND a63=b37
   AND a19=b36
   AND a5=b24
   AND b7=a44
   AND b33=a11
   AND b13=a17
   AND b32=a1
   AND b54=a4
   AND a16=b17
   AND a32=b18;

-- select5 713
SELECT x41,x10,x14,x56,x42,x57,x6,x4,x13,x8,x54,x33,x16,x17,x47,x23,x52,x25,x36,x28,x1,x9,x53,x64,x11,x34,x39,x7,x51,x30,x5,x46,x38,x2,x48,x50,x27,x49,x15,x31,x26,x62,x44,x37,x55,x59,x22,x40,x12,x3,x35,x63,x21,x61,x43,x60,x24,x29,x20,x58,x19,x32,x45
  FROM select5_t22,select5_t24,select5_t39,select5_t64,select5_t52,select5_t62,select5_t35,select5_t10,select5_t55,select5_t6,select5_t40,select5_t12,select5_t8,select5_t5,select5_t2,select5_t29,select5_t37,select5_t54,select5_t56,select5_t32,select5_t41,select5_t25,select5_t51,select5_t63,select5_t19,select5_t49,select5_t53,select5_t23,select5_t9,select5_t31,select5_t7,select5_t11,select5_t28,select5_t26,select5_t48,select5_t45,select5_t15,select5_t43,select5_t36,select5_t57,select5_t20,select5_t4,select5_t44,select5_t38,select5_t50,select5_t60,select5_t16,select5_t13,select5_t42,select5_t61,select5_t34,select5_t47,select5_t3,select5_t33,select5_t59,select5_t27,select5_t30,select5_t46,select5_t1,select5_t58,select5_t17,select5_t21,select5_t14
 WHERE a22=b54
   AND b14=a55
   AND a15=b49
   AND a11=b37
   AND b42=a5
   AND a56=b55
   AND a12=b30
   AND a42=b31
   AND b2=a48
   AND b43=a57
   AND a26=b3
   AND b33=a51
   AND b5=a59
   AND b17=a41
   AND a50=b36
   AND a64=b1
   AND b34=a30
   AND a32=3
   AND a37=b22
   AND b38=a31
   AND a47=b21
   AND b64=a27
   AND b63=a46
   AND a1=b13
   AND b20=a28
   AND b23=a35
   AND b24=a2
   AND a20=b15
   AND a54=b46
   AND a34=b52
   AND a3=b61
   AND a14=b50
   AND b26=a60
   AND b4=a7
   AND b27=a44
   AND b45=a43
   AND b12=a13
   AND a40=b57
   AND a45=b47
   AND a49=b44
   AND b28=a8
   AND b7=a53
   AND a29=b35
   AND a58=b40
   AND a10=b9
   AND a33=b8
   AND a38=b10
   AND b60=a16
   AND a25=b11
   AND b48=a6
   AND a36=b6
   AND b51=a21
   AND b16=a4
   AND a32=b41
   AND b39=a61
   AND a62=b29
   AND a63=b58
   AND a52=b19
   AND b59=a39
   AND a24=b25
   AND a17=b56
   AND a23=b53
   AND a19=b62;

-- The tables.

-- fixture: CREATE TABLE select1_t1(a INTEGER, b INTEGER, c INTEGER, d INTEGER, e INTEGER);
-- fixture: INSERT INTO select1_t1 VALUES (104,100,102,101,103), (107,105,106,108,109), (111,112,113,114,110),
-- fixture: (115,118,119,116,117), (121,124,123,122,120), (127,129,125,128,126), (131,130,134,133,132),
-- fixture: (138,139,137,136,135), (142,143,141,140,144), (149,145,147,148,146), (153,151,150,154,152),
-- fixture: (159,158,155,156,157), (163,160,161,164,162), (168,167,166,169,165), (174,170,172,171,173),
-- fixture: (179,175,176,178,177), (182,181,184,183,180), (188,186,187,185,189), (191,194,193,190,192),
-- fixture: (199,198,195,196,197), (201,200,202,203,204), (205,206,208,207,209), (213,211,214,212,210),
-- fixture: (216,218,215,217,219), (220,223,224,222,221), (229,228,225,226,227), (234,232,231,233,230),
-- fixture: (239,236,235,238,237), (243,240,244,241,242), (245,249,247,248,246);

-- fixture: CREATE TABLE select4_t1(a1 INTEGER, b1 INTEGER, c1 INTEGER, d1 INTEGER, e1 INTEGER, x1 VARCHAR(30));
-- fixture: CREATE TABLE select4_t2(a2 INTEGER, b2 INTEGER, c2 INTEGER, d2 INTEGER, e2 INTEGER, x2 VARCHAR(30));
-- fixture: CREATE TABLE select4_t3(a3 INTEGER, b3 INTEGER, c3 INTEGER, d3 INTEGER, e3 INTEGER, x3 VARCHAR(30));
-- fixture: CREATE TABLE select4_t4(a4 INTEGER, b4 INTEGER, c4 INTEGER, d4 INTEGER, e4 INTEGER, x4 VARCHAR(30));
-- fixture: CREATE TABLE select4_t5(a5 INTEGER, b5 INTEGER, c5 INTEGER, d5 INTEGER, e5 INTEGER, x5 VARCHAR(30));
-- fixture: CREATE TABLE select4_t6(a6 INTEGER, b6 INTEGER, c6 INTEGER, d6 INTEGER, e6 INTEGER, x6 VARCHAR(30));
-- fixture: CREATE TABLE select4_t7(a7 INTEGER, b7 INTEGER, c7 INTEGER, d7 INTEGER, e7 INTEGER, x7 VARCHAR(30));
-- fixture: CREATE TABLE select4_t8(a8 INTEGER, b8 INTEGER, c8 INTEGER, d8 INTEGER, e8 INTEGER, x8 VARCHAR(30));
-- fixture: CREATE TABLE select4_t9(a9 INTEGER, b9 INTEGER, c9 INTEGER, d9 INTEGER, e9 INTEGER, x9 VARCHAR(30));
-- fixture: CREATE INDEX select4_t1i0 ON select4_t1(a1,b1,c1,d1,e1,x1);
-- fixture: CREATE INDEX select4_t1i1 ON select4_t1(b1,c1,d1,e1,x1);
-- fixture: CREATE INDEX select4_t1i2 ON select4_t1(c1,d1,e1,x1);
-- fixture: CREATE INDEX select4_t1i3 ON select4_t1(d1,e1,x1);
-- fixture: CREATE INDEX select4_t1i4 ON select4_t1(e1,x1);
-- fixture: CREATE INDEX select4_t2a2 ON select4_t2(a2);
-- fixture: CREATE INDEX select4_t2b2 ON select4_t2(b2);
-- fixture: CREATE INDEX select4_t2c2 ON select4_t2(c2);
-- fixture: CREATE INDEX select4_t2d2 ON select4_t2(d2);
-- fixture: CREATE INDEX select4_t2e2 ON select4_t2(e2);
-- fixture: CREATE INDEX select4_t3a3 ON select4_t3(a3);
-- fixture: CREATE INDEX select4_t4b4 ON select4_t4(b4);
-- fixture: CREATE INDEX select4_t5c5 ON select4_t5(c5);
-- fixture: CREATE INDEX select4_t6d6 ON select4_t6(d6);
-- fixture: CREATE INDEX select4_t7e7 ON select4_t7(e7);
-- fixture: CREATE INDEX select4_t8all ON select4_t8(e8 DESC, d8 ASC, c8 DESC, b8 ASC, a8 DESC);
-- fixture: INSERT INTO select4_t1 VALUES (382,414,67,992,483,'table tn1 row 1'),
-- fixture: (231,468,97,414,795,'table tn1 row 2'), (810,355,805,274,858,'table tn1 row 3'),
-- fixture: (536,956,417,418,381,'table tn1 row 4'), (479,43,902,294,685,'table tn1 row 5'),
-- fixture: (820,242,309,492,355,'table tn1 row 6'), (754,808,865,972,313,'table tn1 row 7'),
-- fixture: (950,822,526,310,646,'table tn1 row 8'), (607,711,870,223,14,'table tn1 row 9'),
-- fixture: (75,387,530,529,228,'table tn1 row 10'), (438,726,208,748,166,'table tn1 row 11'),
-- fixture: (622,853,762,172,113,'table tn1 row 12'), (553,762,498,467,616,'table tn1 row 13'),
-- fixture: (32,486,570,394,522,'table tn1 row 14'), (173,523,675,86,872,'table tn1 row 15'),
-- fixture: (702,645,966,820,497,'table tn1 row 16'), (967,128,585,581,921,'table tn1 row 17'),
-- fixture: (382,270,882,619,963,'table tn1 row 18'), (629,584,253,504,695,'table tn1 row 19'),
-- fixture: (52,132,315,25,210,'table tn1 row 20'), (352,523,458,87,816,'table tn1 row 21'),
-- fixture: (936,857,379,942,52,'table tn1 row 22'), (779,446,814,323,732,'table tn1 row 23'),
-- fixture: (330,556,623,828,904,'table tn1 row 24'), (147,253,523,432,161,'table tn1 row 25'),
-- fixture: (283,981,172,899,299,'table tn1 row 26'), (674,346,774,297,89,'table tn1 row 27'),
-- fixture: (363,280,805,141,737,'table tn1 row 28'), (109,295,136,678,312,'table tn1 row 29'),
-- fixture: (853,993,775,213,779,'table tn1 row 30'), (643,435,654,586,546,'table tn1 row 31'),
-- fixture: (380,255,36,990,667,'table tn1 row 32'), (732,42,905,175,625,'table tn1 row 33'),
-- fixture: (988,639,88,130,962,'table tn1 row 34'), (862,682,272,949,772,'table tn1 row 35'),
-- fixture: (451,525,690,346,880,'table tn1 row 36'), (918,681,152,416,268,'table tn1 row 37'),
-- fixture: (337,462,3,407,72,'table tn1 row 38'), (268,594,419,265,815,'table tn1 row 39'),
-- fixture: (864,75,771,47,255,'table tn1 row 40'), (492,26,534,712,855,'table tn1 row 41'),
-- fixture: (460,633,390,679,523,'table tn1 row 42'), (604,788,681,121,443,'table tn1 row 43'),
-- fixture: (668,303,388,412,51,'table tn1 row 44'), (517,670,204,654,463,'table tn1 row 45'),
-- fixture: (371,49,871,275,146,'table tn1 row 46'), (358,278,343,655,766,'table tn1 row 47'),
-- fixture: (268,563,387,571,733,'table tn1 row 48'), (406,266,787,955,695,'table tn1 row 49'),
-- fixture: (866,48,608,922,531,'table tn1 row 50'), (738,569,885,105,89,'table tn1 row 51'),
-- fixture: (544,233,617,55,12,'table tn1 row 52'), (591,94,259,349,402,'table tn1 row 53'),
-- fixture: (461,652,864,750,430,'table tn1 row 54'), (953,254,765,902,96,'table tn1 row 55'),
-- fixture: (161,754,15,947,671,'table tn1 row 56'), (880,593,626,900,171,'table tn1 row 57'),
-- fixture: (145,579,230,818,328,'table tn1 row 58'), (963,879,69,457,558,'table tn1 row 59'),
-- fixture: (895,803,607,643,838,'table tn1 row 60'), (338,115,531,427,539,'table tn1 row 61'),
-- fixture: (20,696,639,717,117,'table tn1 row 62'), (637,404,548,376,125,'table tn1 row 63'),
-- fixture: (981,440,416,187,135,'table tn1 row 64'), (551,662,976,381,558,'table tn1 row 65'),
-- fixture: (637,282,805,874,158,'table tn1 row 66'), (4,738,685,618,956,'table tn1 row 67'),
-- fixture: (498,944,393,17,997,'table tn1 row 68'), (879,37,553,519,254,'table tn1 row 69'),
-- fixture: (767,447,246,798,546,'table tn1 row 70'), (584,828,788,726,763,'table tn1 row 71'),
-- fixture: (324,447,703,232,943,'table tn1 row 72'), (249,259,979,661,688,'table tn1 row 73'),
-- fixture: (776,149,898,217,181,'table tn1 row 74'), (213,619,680,837,645,'table tn1 row 75'),
-- fixture: (746,942,57,38,298,'table tn1 row 76'), (477,896,481,75,221,'table tn1 row 77'),
-- fixture: (898,556,482,319,813,'table tn1 row 78'), (678,620,62,18,747,'table tn1 row 79'),
-- fixture: (525,422,670,315,288,'table tn1 row 80'), (195,384,788,161,717,'table tn1 row 81'),
-- fixture: (609,55,846,459,693,'table tn1 row 82'), (931,961,876,973,56,'table tn1 row 83'),
-- fixture: (433,807,230,803,683,'table tn1 row 84'), (314,572,12,335,122,'table tn1 row 85'),
-- fixture: (281,420,758,900,811,'table tn1 row 86'), (189,91,683,96,363,'table tn1 row 87'),
-- fixture: (821,227,465,212,247,'table tn1 row 88'), (276,862,207,936,110,'table tn1 row 89'),
-- fixture: (215,269,252,716,615,'table tn1 row 90'), (23,426,441,88,696,'table tn1 row 91'),
-- fixture: (61,362,776,0,95,'table tn1 row 92'), (222,440,955,602,87,'table tn1 row 93'),
-- fixture: (299,307,5,691,717,'table tn1 row 94'), (868,570,772,939,210,'table tn1 row 95'),
-- fixture: (231,850,200,234,55,'table tn1 row 96'), (395,674,915,277,442,'table tn1 row 97'),
-- fixture: (524,345,48,186,484,'table tn1 row 98'), (241,729,168,574,313,'table tn1 row 99'),
-- fixture: (294,766,296,807,731,'table tn1 row 100'), (742,836,506,770,152,'table tn1 row 101'),
-- fixture: (513,211,736,885,284,'table tn1 row 102'), (829,589,980,163,139,'table tn1 row 103'),
-- fixture: (330,88,402,761,90,'table tn1 row 104'), (88,179,4,799,558,'table tn1 row 105'),
-- fixture: (785,894,620,585,748,'table tn1 row 106'), (499,60,284,913,78,'table tn1 row 107'),
-- fixture: (972,5,537,662,222,'table tn1 row 108'), (194,766,39,951,568,'table tn1 row 109'),
-- fixture: (179,226,246,154,148,'table tn1 row 110'), (505,736,636,550,949,'table tn1 row 111'),
-- fixture: (267,283,716,666,367,'table tn1 row 112'), (847,572,637,4,534,'table tn1 row 113'),
-- fixture: (538,213,289,806,48,'table tn1 row 114'), (992,1,346,215,763,'table tn1 row 115'),
-- fixture: (707,113,880,130,117,'table tn1 row 116'), (170,914,683,863,11,'table tn1 row 117'),
-- fixture: (521,281,375,221,628,'table tn1 row 118'), (579,781,299,626,300,'table tn1 row 119'),
-- fixture: (825,247,486,565,582,'table tn1 row 120'), (445,995,765,508,209,'table tn1 row 121'),
-- fixture: (736,350,175,701,897,'table tn1 row 122'), (237,432,368,298,468,'table tn1 row 123'),
-- fixture: (280,32,366,793,436,'table tn1 row 124'), (76,802,420,35,504,'table tn1 row 125'),
-- fixture: (640,779,852,481,896,'table tn1 row 126'), (552,310,629,254,931,'table tn1 row 127'),
-- fixture: (996,297,177,577,602,'table tn1 row 128');
-- fixture: INSERT INTO select4_t2 VALUES (35,729,197,292,769,'table tn2 row 1'),
-- fixture: (308,60,557,416,115,'table tn2 row 2'), (522,640,988,577,679,'table tn2 row 3'),
-- fixture: (471,805,161,513,812,'table tn2 row 4'), (751,489,746,328,117,'table tn2 row 5'),
-- fixture: (374,376,728,14,381,'table tn2 row 6'), (725,857,103,838,564,'table tn2 row 7'),
-- fixture: (98,779,996,539,698,'table tn2 row 8'), (538,714,251,749,673,'table tn2 row 9'),
-- fixture: (863,311,810,743,428,'table tn2 row 10'), (916,585,274,86,521,'table tn2 row 11'),
-- fixture: (993,903,625,198,812,'table tn2 row 12'), (809,811,333,833,548,'table tn2 row 13'),
-- fixture: (455,681,107,225,556,'table tn2 row 14'), (80,820,756,8,706,'table tn2 row 15'),
-- fixture: (680,674,127,914,463,'table tn2 row 16'), (785,90,141,886,788,'table tn2 row 17'),
-- fixture: (709,605,878,448,781,'table tn2 row 18'), (279,846,779,351,223,'table tn2 row 19'),
-- fixture: (637,519,65,373,205,'table tn2 row 20'), (910,418,830,547,671,'table tn2 row 21'),
-- fixture: (544,113,688,351,983,'table tn2 row 22'), (796,819,220,306,411,'table tn2 row 23'),
-- fixture: (590,270,123,389,647,'table tn2 row 24'), (508,170,444,723,965,'table tn2 row 25'),
-- fixture: (254,754,823,334,604,'table tn2 row 26'), (651,725,272,365,654,'table tn2 row 27'),
-- fixture: (175,897,202,516,433,'table tn2 row 28'), (652,414,551,60,151,'table tn2 row 29'),
-- fixture: (545,35,268,621,579,'table tn2 row 30'), (315,532,992,265,564,'table tn2 row 31'),
-- fixture: (159,414,967,19,118,'table tn2 row 32'), (445,279,511,404,721,'table tn2 row 33'),
-- fixture: (245,329,247,860,73,'table tn2 row 34'), (718,357,657,241,510,'table tn2 row 35'),
-- fixture: (91,73,894,682,147,'table tn2 row 36'), (574,776,148,931,621,'table tn2 row 37'),
-- fixture: (9,501,372,153,16,'table tn2 row 38'), (93,177,933,209,682,'table tn2 row 39'),
-- fixture: (588,90,137,723,923,'table tn2 row 40'), (371,635,22,669,428,'table tn2 row 41'),
-- fixture: (324,585,344,260,228,'table tn2 row 42'), (1,968,61,10,696,'table tn2 row 43'),
-- fixture: (769,168,150,806,777,'table tn2 row 44'), (779,938,449,836,427,'table tn2 row 45'),
-- fixture: (773,275,806,977,852,'table tn2 row 46'), (669,796,292,790,445,'table tn2 row 47'),
-- fixture: (139,799,575,263,322,'table tn2 row 48'), (253,676,560,233,938,'table tn2 row 49'),
-- fixture: (802,812,27,541,434,'table tn2 row 50'), (123,592,854,598,499,'table tn2 row 51'),
-- fixture: (751,317,692,398,307,'table tn2 row 52'), (869,966,902,377,114,'table tn2 row 53'),
-- fixture: (775,545,46,750,899,'table tn2 row 54'), (10,278,193,317,282,'table tn2 row 55'),
-- fixture: (760,820,360,86,953,'table tn2 row 56'), (805,818,87,315,783,'table tn2 row 57'),
-- fixture: (2,326,283,23,366,'table tn2 row 58'), (297,226,582,404,815,'table tn2 row 59'),
-- fixture: (660,353,728,215,162,'table tn2 row 60'), (874,504,337,158,125,'table tn2 row 61'),
-- fixture: (283,784,900,790,707,'table tn2 row 62'), (944,93,725,488,688,'table tn2 row 63'),
-- fixture: (735,161,140,873,659,'table tn2 row 64'), (691,543,83,854,505,'table tn2 row 65'),
-- fixture: (268,292,275,704,820,'table tn2 row 66'), (222,380,4,235,997,'table tn2 row 67'),
-- fixture: (733,549,711,803,939,'table tn2 row 68'), (186,173,24,345,37,'table tn2 row 69'),
-- fixture: (505,888,509,546,981,'table tn2 row 70'), (262,823,722,843,213,'table tn2 row 71'),
-- fixture: (415,546,819,332,148,'table tn2 row 72'), (898,501,411,216,963,'table tn2 row 73'),
-- fixture: (853,864,182,654,548,'table tn2 row 74'), (217,217,807,897,512,'table tn2 row 75'),
-- fixture: (664,72,966,256,123,'table tn2 row 76'), (954,527,450,249,386,'table tn2 row 77'),
-- fixture: (936,985,512,838,629,'table tn2 row 78'), (123,706,793,2,56,'table tn2 row 79'),
-- fixture: (817,276,496,177,753,'table tn2 row 80'), (64,859,758,126,524,'table tn2 row 81'),
-- fixture: (901,264,312,405,463,'table tn2 row 82'), (691,643,837,351,140,'table tn2 row 83'),
-- fixture: (304,765,290,537,638,'table tn2 row 84'), (235,632,360,284,671,'table tn2 row 85'),
-- fixture: (495,297,374,476,131,'table tn2 row 86'), (966,649,233,525,294,'table tn2 row 87'),
-- fixture: (56,285,282,195,339,'table tn2 row 88'), (185,220,421,753,936,'table tn2 row 89'),
-- fixture: (594,592,228,651,242,'table tn2 row 90'), (980,433,773,310,547,'table tn2 row 91'),
-- fixture: (442,367,793,892,40,'table tn2 row 92'), (135,170,160,555,441,'table tn2 row 93'),
-- fixture: (209,599,466,80,925,'table tn2 row 94'), (814,145,907,414,808,'table tn2 row 95'),
-- fixture: (543,8,179,367,535,'table tn2 row 96'), (223,211,964,844,138,'table tn2 row 97'),
-- fixture: (266,148,729,137,572,'table tn2 row 98'), (891,634,653,813,945,'table tn2 row 99'),
-- fixture: (987,818,676,362,720,'table tn2 row 100'), (564,139,925,152,554,'table tn2 row 101'),
-- fixture: (922,554,318,772,302,'table tn2 row 102'), (327,442,177,79,428,'table tn2 row 103'),
-- fixture: (336,509,202,813,692,'table tn2 row 104'), (189,181,788,847,955,'table tn2 row 105'),
-- fixture: (789,228,981,498,220,'table tn2 row 106'), (76,351,887,46,699,'table tn2 row 107'),
-- fixture: (927,38,136,760,483,'table tn2 row 108'), (131,21,141,953,841,'table tn2 row 109'),
-- fixture: (851,755,244,887,940,'table tn2 row 110'), (457,932,346,663,560,'table tn2 row 111'),
-- fixture: (382,313,869,454,217,'table tn2 row 112'), (262,628,45,643,655,'table tn2 row 113');
-- fixture: INSERT INTO select4_t3 VALUES (777,827,486,368,602,'table tn3 row 1'),
-- fixture: (244,376,806,314,774,'table tn3 row 2'), (995,632,600,508,833,'table tn3 row 3'),
-- fixture: (396,70,885,683,527,'table tn3 row 4'), (829,595,645,607,494,'table tn3 row 5'),
-- fixture: (754,827,455,437,896,'table tn3 row 6'), (429,617,83,503,993,'table tn3 row 7'),
-- fixture: (696,386,247,231,848,'table tn3 row 8'), (979,701,7,782,702,'table tn3 row 9'),
-- fixture: (42,505,285,109,981,'table tn3 row 10'), (997,998,711,399,914,'table tn3 row 11'),
-- fixture: (551,813,516,641,821,'table tn3 row 12'), (513,914,801,495,724,'table tn3 row 13'),
-- fixture: (879,355,326,184,854,'table tn3 row 14'), (349,542,542,658,304,'table tn3 row 15'),
-- fixture: (245,816,607,538,424,'table tn3 row 16'), (186,927,688,599,266,'table tn3 row 17'),
-- fixture: (347,17,127,307,959,'table tn3 row 18'), (70,685,963,1,145,'table tn3 row 19'),
-- fixture: (822,665,77,483,526,'table tn3 row 20'), (30,382,750,737,951,'table tn3 row 21'),
-- fixture: (697,835,338,647,193,'table tn3 row 22'), (892,616,601,554,552,'table tn3 row 23'),
-- fixture: (499,665,459,429,651,'table tn3 row 24'), (457,876,467,355,854,'table tn3 row 25'),
-- fixture: (996,713,887,520,25,'table tn3 row 26'), (490,73,133,423,586,'table tn3 row 27'),
-- fixture: (899,240,863,825,319,'table tn3 row 28'), (637,549,476,645,401,'table tn3 row 29'),
-- fixture: (935,58,701,2,892,'table tn3 row 30'), (341,677,555,363,975,'table tn3 row 31'),
-- fixture: (836,454,339,737,837,'table tn3 row 32'), (803,360,296,501,271,'table tn3 row 33'),
-- fixture: (380,932,890,364,260,'table tn3 row 34'), (965,977,823,168,932,'table tn3 row 35'),
-- fixture: (218,701,885,17,281,'table tn3 row 36'), (145,482,299,743,829,'table tn3 row 37'),
-- fixture: (34,166,134,541,145,'table tn3 row 38'), (337,407,860,115,467,'table tn3 row 39'),
-- fixture: (727,57,220,711,108,'table tn3 row 40'), (720,295,84,635,135,'table tn3 row 41'),
-- fixture: (751,350,477,238,592,'table tn3 row 42'), (197,273,692,102,239,'table tn3 row 43'),
-- fixture: (591,41,452,403,807,'table tn3 row 44'), (105,122,641,133,365,'table tn3 row 45'),
-- fixture: (282,411,792,428,119,'table tn3 row 46'), (548,874,372,988,231,'table tn3 row 47'),
-- fixture: (162,266,809,944,547,'table tn3 row 48'), (566,146,272,582,690,'table tn3 row 49'),
-- fixture: (262,810,549,950,249,'table tn3 row 50'), (376,860,826,273,425,'table tn3 row 51'),
-- fixture: (608,211,439,46,765,'table tn3 row 52'), (515,566,898,515,848,'table tn3 row 53'),
-- fixture: (784,246,966,336,814,'table tn3 row 54'), (549,381,929,149,550,'table tn3 row 55'),
-- fixture: (594,814,146,650,578,'table tn3 row 56'), (895,456,149,895,596,'table tn3 row 57'),
-- fixture: (12,203,10,720,393,'table tn3 row 58'), (651,710,490,841,254,'table tn3 row 59'),
-- fixture: (143,145,656,826,977,'table tn3 row 60'), (129,340,317,74,794,'table tn3 row 61'),
-- fixture: (364,159,777,850,466,'table tn3 row 62'), (181,577,492,708,876,'table tn3 row 63'),
-- fixture: (135,437,368,118,218,'table tn3 row 64'), (776,534,360,560,459,'table tn3 row 65'),
-- fixture: (265,302,73,913,187,'table tn3 row 66'), (98,317,117,247,318,'table tn3 row 67'),
-- fixture: (971,236,641,967,265,'table tn3 row 68'), (559,649,584,283,83,'table tn3 row 69'),
-- fixture: (614,113,455,270,192,'table tn3 row 70'), (101,983,954,809,211,'table tn3 row 71'),
-- fixture: (992,202,75,164,178,'table tn3 row 72'), (576,434,353,135,4,'table tn3 row 73'),
-- fixture: (478,716,947,764,3,'table tn3 row 74'), (525,566,244,889,120,'table tn3 row 75'),
-- fixture: (383,837,792,38,972,'table tn3 row 76'), (379,103,697,624,536,'table tn3 row 77'),
-- fixture: (964,888,970,444,131,'table tn3 row 78'), (386,788,265,548,136,'table tn3 row 79'),
-- fixture: (364,318,592,173,321,'table tn3 row 80'), (644,740,395,482,406,'table tn3 row 81'),
-- fixture: (198,124,29,726,871,'table tn3 row 82'), (296,445,565,66,913,'table tn3 row 83'),
-- fixture: (234,234,305,896,235,'table tn3 row 84'), (820,368,844,683,275,'table tn3 row 85'),
-- fixture: (16,28,40,487,984,'table tn3 row 86'), (353,480,845,375,853,'table tn3 row 87'),
-- fixture: (699,27,763,354,221,'table tn3 row 88'), (75,272,375,984,119,'table tn3 row 89'),
-- fixture: (727,595,102,642,169,'table tn3 row 90'), (710,790,81,923,147,'table tn3 row 91'),
-- fixture: (164,783,472,886,341,'table tn3 row 92'), (935,127,86,361,232,'table tn3 row 93'),
-- fixture: (560,882,986,134,929,'table tn3 row 94'), (743,178,900,719,846,'table tn3 row 95'),
-- fixture: (788,334,243,662,823,'table tn3 row 96'), (255,152,555,729,449,'table tn3 row 97'),
-- fixture: (872,321,594,958,464,'table tn3 row 98'), (41,464,403,386,818,'table tn3 row 99'),
-- fixture: (863,592,467,624,665,'table tn3 row 100'), (611,130,677,981,913,'table tn3 row 101'),
-- fixture: (190,57,668,913,375,'table tn3 row 102'), (5,224,733,701,813,'table tn3 row 103'),
-- fixture: (344,558,317,553,712,'table tn3 row 104'), (818,156,324,866,593,'table tn3 row 105'),
-- fixture: (763,474,145,415,163,'table tn3 row 106'), (184,76,80,890,600,'table tn3 row 107'),
-- fixture: (368,457,175,220,728,'table tn3 row 108'), (476,339,435,358,425,'table tn3 row 109'),
-- fixture: (378,214,651,982,836,'table tn3 row 110'), (393,720,524,524,192,'table tn3 row 111'),
-- fixture: (499,551,211,95,731,'table tn3 row 112'), (959,847,178,434,177,'table tn3 row 113'),
-- fixture: (913,73,986,139,457,'table tn3 row 114'), (581,832,869,60,155,'table tn3 row 115'),
-- fixture: (500,296,580,797,862,'table tn3 row 116'), (952,392,122,665,138,'table tn3 row 117'),
-- fixture: (729,651,669,729,131,'table tn3 row 118'), (335,686,400,522,470,'table tn3 row 119'),
-- fixture: (697,124,688,217,7,'table tn3 row 120'), (615,198,961,615,87,'table tn3 row 121'),
-- fixture: (532,811,53,603,989,'table tn3 row 122'), (947,405,494,480,605,'table tn3 row 123'),
-- fixture: (306,761,777,871,844,'table tn3 row 124'), (929,269,986,983,844,'table tn3 row 125'),
-- fixture: (197,70,800,170,303,'table tn3 row 126'), (865,584,887,425,333,'table tn3 row 127'),
-- fixture: (275,226,991,260,310,'table tn3 row 128'), (303,779,647,81,272,'table tn3 row 129');
-- fixture: INSERT INTO select4_t4 VALUES (637,907,293,264,377,'table tn4 row 1'),
-- fixture: (756,749,840,249,217,'table tn4 row 2'), (662,884,586,364,405,'table tn4 row 3'),
-- fixture: (606,532,998,574,554,'table tn4 row 4'), (933,387,631,905,147,'table tn4 row 5'),
-- fixture: (825,921,660,777,376,'table tn4 row 6'), (327,323,366,511,619,'table tn4 row 7'),
-- fixture: (901,389,74,429,223,'table tn4 row 8'), (708,167,806,277,358,'table tn4 row 9'),
-- fixture: (997,286,403,223,575,'table tn4 row 10'), (16,721,674,628,237,'table tn4 row 11'),
-- fixture: (234,68,47,877,858,'table tn4 row 12'), (841,76,732,917,184,'table tn4 row 13'),
-- fixture: (952,966,214,728,531,'table tn4 row 14'), (596,175,82,85,252,'table tn4 row 15'),
-- fixture: (81,924,720,212,185,'table tn4 row 16'), (778,587,393,317,290,'table tn4 row 17'),
-- fixture: (857,260,658,657,390,'table tn4 row 18'), (894,551,178,910,1,'table tn4 row 19'),
-- fixture: (723,660,238,349,767,'table tn4 row 20'), (502,563,536,626,188,'table tn4 row 21'),
-- fixture: (752,271,0,665,85,'table tn4 row 22'), (243,402,723,680,123,'table tn4 row 23'),
-- fixture: (337,917,220,658,837,'table tn4 row 24'), (51,765,794,498,350,'table tn4 row 25'),
-- fixture: (260,707,301,653,737,'table tn4 row 26'), (509,434,725,31,698,'table tn4 row 27'),
-- fixture: (540,608,749,706,349,'table tn4 row 28'), (160,220,127,246,885,'table tn4 row 29'),
-- fixture: (621,538,344,661,739,'table tn4 row 30'), (469,829,513,568,9,'table tn4 row 31'),
-- fixture: (605,826,44,442,38,'table tn4 row 32'), (982,627,581,988,381,'table tn4 row 33'),
-- fixture: (625,35,752,376,29,'table tn4 row 34'), (152,40,208,950,557,'table tn4 row 35'),
-- fixture: (423,635,767,409,835,'table tn4 row 36'), (235,982,153,583,273,'table tn4 row 37'),
-- fixture: (72,603,783,309,163,'table tn4 row 38'), (451,735,832,25,141,'table tn4 row 39'),
-- fixture: (386,903,964,736,103,'table tn4 row 40'), (107,708,773,820,592,'table tn4 row 41'),
-- fixture: (558,442,712,136,465,'table tn4 row 42'), (579,961,345,794,300,'table tn4 row 43'),
-- fixture: (605,184,2,507,760,'table tn4 row 44'), (170,58,188,449,480,'table tn4 row 45'),
-- fixture: (271,810,483,491,12,'table tn4 row 46'), (355,267,609,306,931,'table tn4 row 47'),
-- fixture: (948,888,482,60,38,'table tn4 row 48'), (151,860,948,356,217,'table tn4 row 49'),
-- fixture: (589,979,201,781,296,'table tn4 row 50'), (474,678,948,968,63,'table tn4 row 51'),
-- fixture: (447,653,703,983,151,'table tn4 row 52'), (367,498,667,236,312,'table tn4 row 53'),
-- fixture: (159,94,873,881,179,'table tn4 row 54'), (919,700,433,524,631,'table tn4 row 55'),
-- fixture: (31,938,299,943,763,'table tn4 row 56'), (448,295,860,522,35,'table tn4 row 57'),
-- fixture: (422,593,297,197,511,'table tn4 row 58'), (580,243,619,146,719,'table tn4 row 59'),
-- fixture: (139,294,993,44,312,'table tn4 row 60'), (747,849,728,328,778,'table tn4 row 61'),
-- fixture: (105,319,984,482,792,'table tn4 row 62'), (408,982,157,546,617,'table tn4 row 63'),
-- fixture: (981,607,904,55,482,'table tn4 row 64'), (373,276,273,997,122,'table tn4 row 65'),
-- fixture: (281,288,752,549,600,'table tn4 row 66'), (29,480,971,366,48,'table tn4 row 67'),
-- fixture: (509,139,768,481,71,'table tn4 row 68'), (933,261,0,231,954,'table tn4 row 69'),
-- fixture: (450,23,436,973,596,'table tn4 row 70'), (598,901,585,260,879,'table tn4 row 71'),
-- fixture: (378,589,162,509,397,'table tn4 row 72'), (74,2,936,229,951,'table tn4 row 73'),
-- fixture: (792,107,996,100,738,'table tn4 row 74'), (629,331,6,907,854,'table tn4 row 75'),
-- fixture: (876,606,927,150,324,'table tn4 row 76'), (845,964,804,86,81,'table tn4 row 77'),
-- fixture: (510,816,319,953,415,'table tn4 row 78'), (60,802,471,901,725,'table tn4 row 79'),
-- fixture: (82,644,417,617,692,'table tn4 row 80'), (105,784,484,844,206,'table tn4 row 81'),
-- fixture: (439,535,451,979,37,'table tn4 row 82'), (223,986,936,144,438,'table tn4 row 83'),
-- fixture: (513,634,319,929,677,'table tn4 row 84'), (950,86,508,985,543,'table tn4 row 85'),
-- fixture: (847,579,271,889,916,'table tn4 row 86'), (185,877,455,441,372,'table tn4 row 87'),
-- fixture: (261,892,422,639,820,'table tn4 row 88'), (990,372,690,593,212,'table tn4 row 89'),
-- fixture: (248,577,489,141,850,'table tn4 row 90'), (442,408,758,105,486,'table tn4 row 91'),
-- fixture: (921,765,357,821,6,'table tn4 row 92'), (651,919,675,989,257,'table tn4 row 93'),
-- fixture: (602,882,521,184,476,'table tn4 row 94'), (473,624,424,323,661,'table tn4 row 95'),
-- fixture: (804,357,177,987,491,'table tn4 row 96'), (136,379,584,681,543,'table tn4 row 97'),
-- fixture: (773,137,358,185,552,'table tn4 row 98'), (318,925,215,247,236,'table tn4 row 99'),
-- fixture: (922,941,84,18,977,'table tn4 row 100'), (412,476,39,303,352,'table tn4 row 101'),
-- fixture: (228,713,398,199,512,'table tn4 row 102'), (489,748,88,819,307,'table tn4 row 103'),
-- fixture: (92,469,671,597,816,'table tn4 row 104'), (574,33,221,268,311,'table tn4 row 105'),
-- fixture: (505,847,799,797,546,'table tn4 row 106'), (968,721,854,373,958,'table tn4 row 107'),
-- fixture: (210,407,694,60,565,'table tn4 row 108'), (746,733,791,770,805,'table tn4 row 109'),
-- fixture: (793,289,274,166,790,'table tn4 row 110'), (661,114,119,713,132,'table tn4 row 111');
-- fixture: INSERT INTO select4_t5 VALUES (832,186,734,114,697,'table tn5 row 1'),
-- fixture: (9,998,12,841,851,'table tn5 row 2'), (53,975,196,856,144,'table tn5 row 3'),
-- fixture: (826,79,923,117,937,'table tn5 row 4'), (242,822,599,742,327,'table tn5 row 5'),
-- fixture: (785,951,514,818,206,'table tn5 row 6'), (540,380,723,729,104,'table tn5 row 7'),
-- fixture: (342,858,37,811,271,'table tn5 row 8'), (478,506,299,412,343,'table tn5 row 9'),
-- fixture: (988,554,733,649,661,'table tn5 row 10'), (153,306,672,858,25,'table tn5 row 11'),
-- fixture: (357,548,922,470,730,'table tn5 row 12'), (519,703,443,69,587,'table tn5 row 13'),
-- fixture: (536,26,579,570,104,'table tn5 row 14'), (196,91,697,401,807,'table tn5 row 15'),
-- fixture: (320,759,293,738,311,'table tn5 row 16'), (362,193,44,805,812,'table tn5 row 17'),
-- fixture: (413,499,18,24,287,'table tn5 row 18'), (445,934,809,752,386,'table tn5 row 19'),
-- fixture: (429,530,471,132,41,'table tn5 row 20'), (917,424,152,437,585,'table tn5 row 21'),
-- fixture: (586,930,855,238,130,'table tn5 row 22'), (335,897,222,343,589,'table tn5 row 23'),
-- fixture: (330,860,437,555,899,'table tn5 row 24'), (270,113,825,780,696,'table tn5 row 25'),
-- fixture: (190,69,185,910,727,'table tn5 row 26'), (114,260,681,835,22,'table tn5 row 27'),
-- fixture: (421,731,915,152,758,'table tn5 row 28'), (556,159,756,269,436,'table tn5 row 29'),
-- fixture: (319,685,101,1,758,'table tn5 row 30'), (447,629,149,360,155,'table tn5 row 31'),
-- fixture: (69,623,734,806,480,'table tn5 row 32'), (730,989,351,667,522,'table tn5 row 33'),
-- fixture: (757,412,598,521,72,'table tn5 row 34'), (18,782,824,938,902,'table tn5 row 35'),
-- fixture: (34,82,721,309,729,'table tn5 row 36'), (392,234,544,883,737,'table tn5 row 37'),
-- fixture: (297,390,668,782,522,'table tn5 row 38'), (335,143,747,769,143,'table tn5 row 39'),
-- fixture: (667,320,797,495,232,'table tn5 row 40'), (878,774,158,282,437,'table tn5 row 41'),
-- fixture: (163,292,348,321,270,'table tn5 row 42'), (837,433,729,787,558,'table tn5 row 43'),
-- fixture: (710,393,868,792,610,'table tn5 row 44'), (544,878,31,779,885,'table tn5 row 45'),
-- fixture: (921,657,894,557,772,'table tn5 row 46'), (174,526,56,479,725,'table tn5 row 47'),
-- fixture: (602,391,489,271,104,'table tn5 row 48'), (522,971,797,263,640,'table tn5 row 49'),
-- fixture: (180,26,485,33,708,'table tn5 row 50'), (599,661,147,4,18,'table tn5 row 51'),
-- fixture: (683,98,678,965,621,'table tn5 row 52'), (615,326,941,155,150,'table tn5 row 53'),
-- fixture: (958,205,960,919,888,'table tn5 row 54'), (319,544,3,745,702,'table tn5 row 55'),
-- fixture: (867,861,856,565,34,'table tn5 row 56'), (696,336,649,369,511,'table tn5 row 57'),
-- fixture: (821,771,625,810,184,'table tn5 row 58'), (334,772,819,806,749,'table tn5 row 59'),
-- fixture: (800,502,989,855,364,'table tn5 row 60'), (513,716,602,520,995,'table tn5 row 61'),
-- fixture: (54,717,805,772,716,'table tn5 row 62'), (675,705,818,276,923,'table tn5 row 63'),
-- fixture: (476,531,86,514,154,'table tn5 row 64'), (960,846,927,542,499,'table tn5 row 65'),
-- fixture: (81,855,130,369,440,'table tn5 row 66'), (369,403,155,789,944,'table tn5 row 67'),
-- fixture: (267,665,628,419,894,'table tn5 row 68'), (332,161,756,492,554,'table tn5 row 69'),
-- fixture: (685,609,250,855,258,'table tn5 row 70'), (89,230,820,413,689,'table tn5 row 71'),
-- fixture: (853,26,261,98,561,'table tn5 row 72'), (342,744,50,937,187,'table tn5 row 73'),
-- fixture: (296,789,198,255,906,'table tn5 row 74'), (818,495,774,960,971,'table tn5 row 75'),
-- fixture: (339,234,585,361,180,'table tn5 row 76'), (349,84,187,480,894,'table tn5 row 77'),
-- fixture: (301,640,422,685,592,'table tn5 row 78'), (153,587,443,691,98,'table tn5 row 79'),
-- fixture: (235,874,855,856,764,'table tn5 row 80'), (311,820,766,602,68,'table tn5 row 81'),
-- fixture: (148,179,634,963,13,'table tn5 row 82'), (514,736,163,32,887,'table tn5 row 83'),
-- fixture: (485,729,936,964,943,'table tn5 row 84'), (904,336,147,616,188,'table tn5 row 85'),
-- fixture: (817,56,601,274,352,'table tn5 row 86'), (99,321,799,814,9,'table tn5 row 87'),
-- fixture: (132,942,384,118,874,'table tn5 row 88'), (929,193,441,991,686,'table tn5 row 89'),
-- fixture: (5,674,570,537,975,'table tn5 row 90'), (270,606,689,59,141,'table tn5 row 91'),
-- fixture: (597,389,978,280,655,'table tn5 row 92'), (341,273,613,219,594,'table tn5 row 93'),
-- fixture: (626,183,545,553,342,'table tn5 row 94'), (50,33,72,171,470,'table tn5 row 95'),
-- fixture: (642,484,844,916,929,'table tn5 row 96'), (331,661,657,462,586,'table tn5 row 97'),
-- fixture: (851,338,924,111,732,'table tn5 row 98'), (743,511,934,682,446,'table tn5 row 99'),
-- fixture: (373,231,18,940,549,'table tn5 row 100'), (637,784,551,847,441,'table tn5 row 101'),
-- fixture: (882,620,249,731,225,'table tn5 row 102'), (976,569,313,757,209,'table tn5 row 103'),
-- fixture: (24,723,941,313,470,'table tn5 row 104'), (721,695,27,957,157,'table tn5 row 105'),
-- fixture: (242,559,442,634,68,'table tn5 row 106'), (55,716,140,977,656,'table tn5 row 107'),
-- fixture: (749,847,210,42,718,'table tn5 row 108'), (796,159,527,344,802,'table tn5 row 109'),
-- fixture: (740,605,696,443,390,'table tn5 row 110');
-- fixture: INSERT INTO select4_t6 VALUES (384,92,928,192,840,'table tn6 row 1'),
-- fixture: (718,989,534,147,469,'table tn6 row 2'), (211,463,768,500,67,'table tn6 row 3'),
-- fixture: (851,875,416,993,750,'table tn6 row 4'), (683,882,369,66,417,'table tn6 row 5'),
-- fixture: (392,217,446,867,31,'table tn6 row 6'), (293,876,522,367,237,'table tn6 row 7'),
-- fixture: (116,230,506,355,731,'table tn6 row 8'), (238,923,4,807,353,'table tn6 row 9'),
-- fixture: (751,549,35,446,958,'table tn6 row 10'), (829,606,620,974,972,'table tn6 row 11'),
-- fixture: (132,905,615,467,14,'table tn6 row 12'), (128,461,480,186,588,'table tn6 row 13'),
-- fixture: (531,290,25,729,503,'table tn6 row 14'), (537,984,729,489,283,'table tn6 row 15'),
-- fixture: (40,63,769,790,808,'table tn6 row 16'), (540,601,28,269,431,'table tn6 row 17'),
-- fixture: (973,421,270,151,809,'table tn6 row 18'), (839,774,54,393,230,'table tn6 row 19'),
-- fixture: (653,954,749,956,646,'table tn6 row 20'), (811,629,297,689,893,'table tn6 row 21'),
-- fixture: (222,834,434,172,345,'table tn6 row 22'), (966,276,807,911,847,'table tn6 row 23'),
-- fixture: (653,290,504,129,915,'table tn6 row 24'), (861,906,328,197,274,'table tn6 row 25'),
-- fixture: (821,507,751,35,257,'table tn6 row 26'), (971,710,561,463,241,'table tn6 row 27'),
-- fixture: (405,350,864,931,90,'table tn6 row 28'), (452,226,122,924,585,'table tn6 row 29'),
-- fixture: (66,449,123,734,554,'table tn6 row 30'), (787,967,216,581,883,'table tn6 row 31'),
-- fixture: (870,575,12,974,495,'table tn6 row 32'), (740,0,11,271,574,'table tn6 row 33'),
-- fixture: (240,158,282,256,523,'table tn6 row 34'), (45,390,992,667,707,'table tn6 row 35'),
-- fixture: (129,350,832,929,77,'table tn6 row 36'), (359,0,942,376,798,'table tn6 row 37'),
-- fixture: (414,993,415,846,601,'table tn6 row 38'), (366,583,718,869,255,'table tn6 row 39'),
-- fixture: (300,267,34,277,95,'table tn6 row 40'), (436,880,513,613,24,'table tn6 row 41'),
-- fixture: (564,974,242,2,100,'table tn6 row 42'), (104,905,187,974,634,'table tn6 row 43'),
-- fixture: (386,243,430,196,74,'table tn6 row 44'), (672,604,411,2,631,'table tn6 row 45'),
-- fixture: (62,223,146,457,747,'table tn6 row 46'), (1,351,424,729,633,'table tn6 row 47'),
-- fixture: (255,541,975,674,154,'table tn6 row 48'), (706,739,938,797,175,'table tn6 row 49'),
-- fixture: (818,490,441,405,654,'table tn6 row 50'), (85,214,637,560,511,'table tn6 row 51'),
-- fixture: (233,229,500,855,673,'table tn6 row 52'), (522,511,177,822,5,'table tn6 row 53'),
-- fixture: (33,262,961,458,67,'table tn6 row 54'), (474,281,45,73,617,'table tn6 row 55'),
-- fixture: (811,963,295,60,595,'table tn6 row 56'), (129,696,528,991,286,'table tn6 row 57'),
-- fixture: (825,392,648,424,225,'table tn6 row 58'), (64,296,752,786,550,'table tn6 row 59'),
-- fixture: (963,537,963,72,850,'table tn6 row 60'), (396,461,159,711,531,'table tn6 row 61'),
-- fixture: (355,997,452,647,754,'table tn6 row 62'), (657,512,442,366,95,'table tn6 row 63'),
-- fixture: (121,662,491,750,139,'table tn6 row 64'), (692,300,677,561,360,'table tn6 row 65'),
-- fixture: (251,565,673,578,91,'table tn6 row 66'), (877,601,65,590,329,'table tn6 row 67'),
-- fixture: (46,699,377,286,738,'table tn6 row 68'), (182,232,265,473,737,'table tn6 row 69'),
-- fixture: (615,202,135,493,395,'table tn6 row 70'), (148,650,399,321,24,'table tn6 row 71'),
-- fixture: (764,44,413,36,668,'table tn6 row 72'), (643,126,292,600,711,'table tn6 row 73'),
-- fixture: (35,348,66,488,678,'table tn6 row 74'), (696,144,543,970,1,'table tn6 row 75'),
-- fixture: (2,452,12,469,211,'table tn6 row 76'), (585,378,308,901,946,'table tn6 row 77'),
-- fixture: (572,781,528,197,766,'table tn6 row 78'), (173,250,717,161,816,'table tn6 row 79'),
-- fixture: (568,629,84,34,489,'table tn6 row 80'), (725,6,910,942,439,'table tn6 row 81'),
-- fixture: (825,716,609,337,682,'table tn6 row 82'), (799,933,490,778,794,'table tn6 row 83'),
-- fixture: (683,850,572,453,622,'table tn6 row 84'), (731,54,146,664,261,'table tn6 row 85'),
-- fixture: (604,962,287,185,6,'table tn6 row 86'), (610,825,320,21,761,'table tn6 row 87'),
-- fixture: (469,915,161,885,668,'table tn6 row 88'), (518,427,454,852,40,'table tn6 row 89'),
-- fixture: (801,782,258,767,969,'table tn6 row 90'), (680,210,677,428,466,'table tn6 row 91'),
-- fixture: (270,681,267,223,324,'table tn6 row 92');
-- fixture: INSERT INTO select4_t7 VALUES (31,30,931,886,590,'table tn7 row 1'),
-- fixture: (958,892,135,996,27,'table tn7 row 2'), (361,913,529,916,282,'table tn7 row 3'),
-- fixture: (452,175,288,131,272,'table tn7 row 4'), (706,634,146,956,183,'table tn7 row 5'),
-- fixture: (48,867,729,687,372,'table tn7 row 6'), (62,660,709,781,561,'table tn7 row 7'),
-- fixture: (869,868,523,177,979,'table tn7 row 8'), (9,42,744,278,522,'table tn7 row 9'),
-- fixture: (452,808,94,52,826,'table tn7 row 10'), (233,726,302,507,92,'table tn7 row 11'),
-- fixture: (952,362,467,199,319,'table tn7 row 12'), (998,202,441,722,79,'table tn7 row 13'),
-- fixture: (386,820,853,795,844,'table tn7 row 14'), (433,323,589,134,462,'table tn7 row 15'),
-- fixture: (574,670,607,212,31,'table tn7 row 16'), (430,627,344,892,456,'table tn7 row 17'),
-- fixture: (97,579,262,527,31,'table tn7 row 18'), (466,750,22,787,624,'table tn7 row 19'),
-- fixture: (89,422,243,805,816,'table tn7 row 20'), (982,510,432,828,48,'table tn7 row 21'),
-- fixture: (165,426,397,91,290,'table tn7 row 22'), (195,221,305,296,301,'table tn7 row 23'),
-- fixture: (876,655,249,590,976,'table tn7 row 24'), (921,424,954,974,862,'table tn7 row 25'),
-- fixture: (35,764,174,594,288,'table tn7 row 26'), (324,583,488,666,67,'table tn7 row 27'),
-- fixture: (27,495,364,709,887,'table tn7 row 28'), (884,129,780,108,254,'table tn7 row 29'),
-- fixture: (649,813,944,765,903,'table tn7 row 30'), (691,409,498,114,122,'table tn7 row 31'),
-- fixture: (167,340,389,436,168,'table tn7 row 32'), (854,924,78,939,234,'table tn7 row 33'),
-- fixture: (134,804,435,442,988,'table tn7 row 34'), (795,878,661,457,98,'table tn7 row 35'),
-- fixture: (500,220,341,671,4,'table tn7 row 36'), (744,938,260,572,663,'table tn7 row 37'),
-- fixture: (707,503,38,177,955,'table tn7 row 38'), (267,837,648,397,39,'table tn7 row 39'),
-- fixture: (699,813,482,902,587,'table tn7 row 40'), (916,460,180,702,552,'table tn7 row 41'),
-- fixture: (231,66,981,620,503,'table tn7 row 42'), (995,541,855,276,302,'table tn7 row 43'),
-- fixture: (773,798,906,772,462,'table tn7 row 44'), (277,896,781,192,975,'table tn7 row 45'),
-- fixture: (158,949,92,265,782,'table tn7 row 46'), (863,276,931,28,154,'table tn7 row 47'),
-- fixture: (97,396,813,399,408,'table tn7 row 48'), (180,52,725,831,488,'table tn7 row 49'),
-- fixture: (720,781,887,673,827,'table tn7 row 50'), (736,717,14,885,506,'table tn7 row 51'),
-- fixture: (90,306,238,139,499,'table tn7 row 52'), (350,923,764,524,793,'table tn7 row 53'),
-- fixture: (158,506,102,506,851,'table tn7 row 54'), (748,263,795,226,508,'table tn7 row 55'),
-- fixture: (925,720,857,526,455,'table tn7 row 56'), (593,407,553,485,282,'table tn7 row 57'),
-- fixture: (130,120,98,395,689,'table tn7 row 58'), (592,280,688,539,436,'table tn7 row 59'),
-- fixture: (114,191,419,777,344,'table tn7 row 60'), (439,360,948,801,462,'table tn7 row 61'),
-- fixture: (416,308,376,183,432,'table tn7 row 62'), (715,612,41,325,816,'table tn7 row 63'),
-- fixture: (75,517,142,118,184,'table tn7 row 64'), (22,979,557,296,827,'table tn7 row 65'),
-- fixture: (865,159,807,988,127,'table tn7 row 66'), (879,305,635,328,356,'table tn7 row 67'),
-- fixture: (500,832,705,367,197,'table tn7 row 68'), (87,735,333,225,248,'table tn7 row 69'),
-- fixture: (684,166,843,842,945,'table tn7 row 70'), (848,859,816,391,460,'table tn7 row 71'),
-- fixture: (452,24,934,599,89,'table tn7 row 72'), (147,506,341,724,929,'table tn7 row 73'),
-- fixture: (285,250,564,500,841,'table tn7 row 74'), (651,392,691,34,595,'table tn7 row 75'),
-- fixture: (325,266,478,684,688,'table tn7 row 76'), (299,881,317,675,156,'table tn7 row 77'),
-- fixture: (665,921,249,785,6,'table tn7 row 78'), (589,670,280,891,983,'table tn7 row 79'),
-- fixture: (11,679,257,418,904,'table tn7 row 80'), (240,488,970,164,884,'table tn7 row 81'),
-- fixture: (622,178,659,94,183,'table tn7 row 82'), (896,59,12,492,7,'table tn7 row 83'),
-- fixture: (832,105,206,547,455,'table tn7 row 84'), (806,693,596,324,976,'table tn7 row 85'),
-- fixture: (6,973,103,549,971,'table tn7 row 86'), (490,321,284,982,428,'table tn7 row 87'),
-- fixture: (542,374,626,148,291,'table tn7 row 88'), (950,970,301,837,605,'table tn7 row 89'),
-- fixture: (709,396,672,341,103,'table tn7 row 90'), (430,273,344,292,900,'table tn7 row 91'),
-- fixture: (982,861,508,306,860,'table tn7 row 92'), (136,841,966,549,970,'table tn7 row 93'),
-- fixture: (85,67,518,205,562,'table tn7 row 94'), (565,271,232,925,439,'table tn7 row 95'),
-- fixture: (120,455,565,712,120,'table tn7 row 96'), (936,827,585,196,929,'table tn7 row 97'),
-- fixture: (642,480,860,817,782,'table tn7 row 98'), (945,192,377,364,156,'table tn7 row 99'),
-- fixture: (208,636,692,782,201,'table tn7 row 100'), (442,855,80,603,144,'table tn7 row 101'),
-- fixture: (758,519,103,172,826,'table tn7 row 102'), (894,996,606,105,280,'table tn7 row 103'),
-- fixture: (703,83,548,680,303,'table tn7 row 104'), (912,234,682,79,215,'table tn7 row 105'),
-- fixture: (288,222,770,142,815,'table tn7 row 106'), (757,514,575,924,553,'table tn7 row 107'),
-- fixture: (722,562,145,346,638,'table tn7 row 108'), (290,257,375,315,422,'table tn7 row 109'),
-- fixture: (356,660,954,575,918,'table tn7 row 110');
-- fixture: INSERT INTO select4_t8 VALUES (728,984,183,499,469,'table tn8 row 1'),
-- fixture: (239,725,431,116,223,'table tn8 row 2'), (406,934,160,815,431,'table tn8 row 3'),
-- fixture: (312,397,5,738,579,'table tn8 row 4'), (347,665,354,439,14,'table tn8 row 5'),
-- fixture: (638,287,332,833,859,'table tn8 row 6'), (256,870,117,192,305,'table tn8 row 7'),
-- fixture: (795,673,899,112,221,'table tn8 row 8'), (869,540,534,523,422,'table tn8 row 9'),
-- fixture: (838,102,196,554,423,'table tn8 row 10'), (341,878,250,715,533,'table tn8 row 11'),
-- fixture: (72,359,668,805,106,'table tn8 row 12'), (838,454,374,108,592,'table tn8 row 13'),
-- fixture: (127,975,225,737,646,'table tn8 row 14'), (561,1,111,2,893,'table tn8 row 15'),
-- fixture: (578,891,521,711,41,'table tn8 row 16'), (957,459,965,608,678,'table tn8 row 17'),
-- fixture: (504,205,979,124,776,'table tn8 row 18'), (563,259,762,761,44,'table tn8 row 19'),
-- fixture: (913,182,908,474,46,'table tn8 row 20'), (200,640,541,682,942,'table tn8 row 21'),
-- fixture: (637,228,149,269,947,'table tn8 row 22'), (259,705,851,326,561,'table tn8 row 23'),
-- fixture: (254,964,692,48,149,'table tn8 row 24'), (250,761,775,339,179,'table tn8 row 25'),
-- fixture: (443,642,599,781,440,'table tn8 row 26'), (864,624,821,667,956,'table tn8 row 27'),
-- fixture: (855,852,291,446,63,'table tn8 row 28'), (5,405,461,330,384,'table tn8 row 29'),
-- fixture: (306,162,266,769,487,'table tn8 row 30'), (946,951,691,811,510,'table tn8 row 31'),
-- fixture: (952,269,448,14,272,'table tn8 row 32'), (90,656,284,494,221,'table tn8 row 33'),
-- fixture: (314,8,720,883,175,'table tn8 row 34'), (15,313,260,179,64,'table tn8 row 35'),
-- fixture: (701,253,683,456,866,'table tn8 row 36'), (920,803,79,511,203,'table tn8 row 37'),
-- fixture: (591,992,705,542,548,'table tn8 row 38'), (564,244,275,631,204,'table tn8 row 39'),
-- fixture: (328,963,61,845,846,'table tn8 row 40'), (153,696,299,494,295,'table tn8 row 41'),
-- fixture: (359,145,961,96,233,'table tn8 row 42'), (882,219,866,651,333,'table tn8 row 43'),
-- fixture: (388,175,943,862,904,'table tn8 row 44'), (848,386,187,683,761,'table tn8 row 45'),
-- fixture: (241,773,647,767,455,'table tn8 row 46'), (327,308,419,482,635,'table tn8 row 47'),
-- fixture: (672,211,789,580,736,'table tn8 row 48'), (514,603,229,512,811,'table tn8 row 49'),
-- fixture: (99,647,790,463,608,'table tn8 row 50'), (402,542,168,735,620,'table tn8 row 51'),
-- fixture: (579,352,150,756,933,'table tn8 row 52'), (47,366,249,93,488,'table tn8 row 53'),
-- fixture: (822,677,297,422,186,'table tn8 row 54'), (883,52,381,391,416,'table tn8 row 55'),
-- fixture: (359,487,427,610,242,'table tn8 row 56'), (184,906,648,370,476,'table tn8 row 57'),
-- fixture: (807,806,154,161,617,'table tn8 row 58'), (183,563,321,690,972,'table tn8 row 59'),
-- fixture: (628,493,513,541,578,'table tn8 row 60'), (954,741,935,814,632,'table tn8 row 61'),
-- fixture: (474,958,136,936,199,'table tn8 row 62'), (841,702,563,344,700,'table tn8 row 63'),
-- fixture: (650,34,501,630,980,'table tn8 row 64'), (472,397,375,835,349,'table tn8 row 65'),
-- fixture: (171,155,656,761,310,'table tn8 row 66'), (794,98,563,916,485,'table tn8 row 67'),
-- fixture: (386,300,901,210,463,'table tn8 row 68'), (474,9,501,291,392,'table tn8 row 69'),
-- fixture: (467,807,154,627,579,'table tn8 row 70'), (248,369,693,989,809,'table tn8 row 71'),
-- fixture: (994,370,298,384,495,'table tn8 row 72'), (127,564,461,486,881,'table tn8 row 73'),
-- fixture: (961,511,283,81,981,'table tn8 row 74'), (651,461,279,743,38,'table tn8 row 75'),
-- fixture: (331,503,394,101,273,'table tn8 row 76'), (653,364,965,731,22,'table tn8 row 77'),
-- fixture: (671,105,74,636,944,'table tn8 row 78'), (586,769,907,141,874,'table tn8 row 79'),
-- fixture: (328,922,799,899,377,'table tn8 row 80'), (963,365,730,525,296,'table tn8 row 81'),
-- fixture: (445,325,418,327,792,'table tn8 row 82'), (957,469,844,880,833,'table tn8 row 83'),
-- fixture: (553,609,273,472,411,'table tn8 row 84'), (70,523,979,20,463,'table tn8 row 85'),
-- fixture: (46,792,119,675,497,'table tn8 row 86'), (702,184,690,534,329,'table tn8 row 87'),
-- fixture: (400,6,486,197,381,'table tn8 row 88'), (661,7,998,876,955,'table tn8 row 89'),
-- fixture: (923,351,188,623,966,'table tn8 row 90'), (289,997,508,615,260,'table tn8 row 91'),
-- fixture: (597,889,32,706,579,'table tn8 row 92'), (66,725,151,849,512,'table tn8 row 93'),
-- fixture: (150,770,404,108,806,'table tn8 row 94'), (502,981,166,894,918,'table tn8 row 95'),
-- fixture: (129,466,88,466,320,'table tn8 row 96'), (417,755,113,58,600,'table tn8 row 97'),
-- fixture: (54,324,231,889,586,'table tn8 row 98'), (210,615,421,190,105,'table tn8 row 99'),
-- fixture: (113,394,377,223,729,'table tn8 row 100'), (774,365,230,366,442,'table tn8 row 101'),
-- fixture: (826,186,100,624,7,'table tn8 row 102'), (242,796,442,637,180,'table tn8 row 103'),
-- fixture: (900,690,233,950,919,'table tn8 row 104'), (453,155,77,953,421,'table tn8 row 105'),
-- fixture: (12,790,544,50,383,'table tn8 row 106'), (894,952,93,484,682,'table tn8 row 107'),
-- fixture: (620,704,973,60,864,'table tn8 row 108'), (312,862,321,945,56,'table tn8 row 109');
-- fixture: INSERT INTO select4_t9 VALUES (450,95,973,389,679,'table tn9 row 1'),
-- fixture: (776,680,834,960,704,'table tn9 row 2'), (685,63,151,23,418,'table tn9 row 3'),
-- fixture: (318,127,288,909,278,'table tn9 row 4'), (413,379,62,450,788,'table tn9 row 5'),
-- fixture: (803,612,662,737,452,'table tn9 row 6'), (435,171,272,464,954,'table tn9 row 7'),
-- fixture: (879,285,257,770,860,'table tn9 row 8'), (102,818,469,926,854,'table tn9 row 9'),
-- fixture: (468,342,188,399,335,'table tn9 row 10'), (458,804,419,606,197,'table tn9 row 11'),
-- fixture: (17,239,332,744,267,'table tn9 row 12'), (18,496,905,166,230,'table tn9 row 13'),
-- fixture: (389,819,764,759,965,'table tn9 row 14'), (511,423,349,549,477,'table tn9 row 15'),
-- fixture: (964,783,64,855,653,'table tn9 row 16'), (297,848,146,467,942,'table tn9 row 17'),
-- fixture: (747,789,252,226,426,'table tn9 row 18'), (982,703,801,938,15,'table tn9 row 19'),
-- fixture: (263,210,171,922,61,'table tn9 row 20'), (463,26,87,602,263,'table tn9 row 21'),
-- fixture: (685,446,992,790,542,'table tn9 row 22'), (41,262,39,495,657,'table tn9 row 23'),
-- fixture: (830,524,687,665,804,'table tn9 row 24'), (694,893,351,224,30,'table tn9 row 25'),
-- fixture: (326,880,253,808,647,'table tn9 row 26'), (177,926,531,682,486,'table tn9 row 27'),
-- fixture: (660,228,224,554,35,'table tn9 row 28'), (924,50,853,145,699,'table tn9 row 29'),
-- fixture: (474,868,767,268,799,'table tn9 row 30'), (356,15,37,142,694,'table tn9 row 31'),
-- fixture: (815,122,935,601,858,'table tn9 row 32'), (378,13,751,25,744,'table tn9 row 33'),
-- fixture: (535,864,955,568,264,'table tn9 row 34'), (488,595,101,161,819,'table tn9 row 35'),
-- fixture: (841,913,569,965,947,'table tn9 row 36'), (429,667,601,95,383,'table tn9 row 37'),
-- fixture: (764,549,515,161,368,'table tn9 row 38'), (251,456,836,919,978,'table tn9 row 39'),
-- fixture: (553,211,793,878,255,'table tn9 row 40'), (5,142,222,818,873,'table tn9 row 41'),
-- fixture: (559,66,811,235,383,'table tn9 row 42'), (683,16,863,591,133,'table tn9 row 43'),
-- fixture: (28,348,254,959,195,'table tn9 row 44'), (14,361,526,86,934,'table tn9 row 45'),
-- fixture: (149,410,843,388,723,'table tn9 row 46'), (258,326,487,305,854,'table tn9 row 47'),
-- fixture: (567,236,800,264,968,'table tn9 row 48'), (218,136,451,745,837,'table tn9 row 49'),
-- fixture: (56,171,643,660,107,'table tn9 row 50'), (240,688,232,283,418,'table tn9 row 51'),
-- fixture: (611,912,323,912,737,'table tn9 row 52'), (78,827,526,360,801,'table tn9 row 53'),
-- fixture: (824,214,98,688,944,'table tn9 row 54'), (847,525,884,553,149,'table tn9 row 55'),
-- fixture: (72,77,370,899,117,'table tn9 row 56'), (115,64,95,439,621,'table tn9 row 57'),
-- fixture: (953,312,278,628,486,'table tn9 row 58'), (821,122,857,694,445,'table tn9 row 59'),
-- fixture: (215,125,894,316,477,'table tn9 row 60'), (905,19,613,489,845,'table tn9 row 61'),
-- fixture: (847,19,75,129,549,'table tn9 row 62'), (218,746,347,679,388,'table tn9 row 63'),
-- fixture: (610,122,187,646,251,'table tn9 row 64'), (905,128,327,51,647,'table tn9 row 65'),
-- fixture: (972,549,252,795,844,'table tn9 row 66'), (160,269,923,274,943,'table tn9 row 67'),
-- fixture: (739,900,118,720,736,'table tn9 row 68'), (919,751,391,347,19,'table tn9 row 69'),
-- fixture: (269,5,688,967,687,'table tn9 row 70'), (349,301,936,104,19,'table tn9 row 71'),
-- fixture: (335,170,534,345,82,'table tn9 row 72'), (148,891,975,686,127,'table tn9 row 73'),
-- fixture: (11,803,587,763,841,'table tn9 row 74'), (549,936,240,258,944,'table tn9 row 75'),
-- fixture: (959,578,739,646,868,'table tn9 row 76'), (662,759,807,332,672,'table tn9 row 77'),
-- fixture: (706,12,696,383,301,'table tn9 row 78'), (304,426,579,270,995,'table tn9 row 79'),
-- fixture: (172,568,547,821,788,'table tn9 row 80'), (69,118,180,662,291,'table tn9 row 81'),
-- fixture: (712,74,402,495,619,'table tn9 row 82'), (962,855,639,967,607,'table tn9 row 83'),
-- fixture: (416,227,273,681,987,'table tn9 row 84'), (875,858,126,597,161,'table tn9 row 85'),
-- fixture: (757,447,809,618,307,'table tn9 row 86'), (811,178,732,55,936,'table tn9 row 87'),
-- fixture: (584,2,110,678,353,'table tn9 row 88'), (295,103,739,525,575,'table tn9 row 89'),
-- fixture: (485,821,87,732,239,'table tn9 row 90'), (365,245,734,608,567,'table tn9 row 91'),
-- fixture: (273,214,457,463,146,'table tn9 row 92'), (891,421,90,147,150,'table tn9 row 93'),
-- fixture: (104,289,575,111,218,'table tn9 row 94'), (457,152,547,668,750,'table tn9 row 95'),
-- fixture: (548,832,711,420,792,'table tn9 row 96'), (240,149,476,987,713,'table tn9 row 97'),
-- fixture: (907,251,60,164,245,'table tn9 row 98');

-- fixture: CREATE TABLE select5_t1(a1 INTEGER PRIMARY KEY, b1 INTEGER, x1 VARCHAR(40));
-- fixture: CREATE TABLE select5_t2(a2 INTEGER PRIMARY KEY, b2 INTEGER, x2 VARCHAR(40));
-- fixture: CREATE TABLE select5_t3(a3 INTEGER PRIMARY KEY, b3 INTEGER, x3 VARCHAR(40));
-- fixture: CREATE TABLE select5_t4(a4 INTEGER PRIMARY KEY, b4 INTEGER, x4 VARCHAR(40));
-- fixture: CREATE TABLE select5_t5(a5 INTEGER PRIMARY KEY, b5 INTEGER, x5 VARCHAR(40));
-- fixture: CREATE TABLE select5_t6(a6 INTEGER PRIMARY KEY, b6 INTEGER, x6 VARCHAR(40));
-- fixture: CREATE TABLE select5_t7(a7 INTEGER PRIMARY KEY, b7 INTEGER, x7 VARCHAR(40));
-- fixture: CREATE TABLE select5_t8(a8 INTEGER PRIMARY KEY, b8 INTEGER, x8 VARCHAR(40));
-- fixture: CREATE TABLE select5_t9(a9 INTEGER PRIMARY KEY, b9 INTEGER, x9 VARCHAR(40));
-- fixture: CREATE TABLE select5_t10(a10 INTEGER PRIMARY KEY, b10 INTEGER, x10 VARCHAR(40));
-- fixture: CREATE TABLE select5_t11(a11 INTEGER PRIMARY KEY, b11 INTEGER, x11 VARCHAR(40));
-- fixture: CREATE TABLE select5_t12(a12 INTEGER PRIMARY KEY, b12 INTEGER, x12 VARCHAR(40));
-- fixture: CREATE TABLE select5_t13(a13 INTEGER PRIMARY KEY, b13 INTEGER, x13 VARCHAR(40));
-- fixture: CREATE TABLE select5_t14(a14 INTEGER PRIMARY KEY, b14 INTEGER, x14 VARCHAR(40));
-- fixture: CREATE TABLE select5_t15(a15 INTEGER PRIMARY KEY, b15 INTEGER, x15 VARCHAR(40));
-- fixture: CREATE TABLE select5_t16(a16 INTEGER PRIMARY KEY, b16 INTEGER, x16 VARCHAR(40));
-- fixture: CREATE TABLE select5_t17(a17 INTEGER PRIMARY KEY, b17 INTEGER, x17 VARCHAR(40));
-- fixture: CREATE TABLE select5_t18(a18 INTEGER PRIMARY KEY, b18 INTEGER, x18 VARCHAR(40));
-- fixture: CREATE TABLE select5_t19(a19 INTEGER PRIMARY KEY, b19 INTEGER, x19 VARCHAR(40));
-- fixture: CREATE TABLE select5_t20(a20 INTEGER PRIMARY KEY, b20 INTEGER, x20 VARCHAR(40));
-- fixture: CREATE TABLE select5_t21(a21 INTEGER PRIMARY KEY, b21 INTEGER, x21 VARCHAR(40));
-- fixture: CREATE TABLE select5_t22(a22 INTEGER PRIMARY KEY, b22 INTEGER, x22 VARCHAR(40));
-- fixture: CREATE TABLE select5_t23(a23 INTEGER PRIMARY KEY, b23 INTEGER, x23 VARCHAR(40));
-- fixture: CREATE TABLE select5_t24(a24 INTEGER PRIMARY KEY, b24 INTEGER, x24 VARCHAR(40));
-- fixture: CREATE TABLE select5_t25(a25 INTEGER PRIMARY KEY, b25 INTEGER, x25 VARCHAR(40));
-- fixture: CREATE TABLE select5_t26(a26 INTEGER PRIMARY KEY, b26 INTEGER, x26 VARCHAR(40));
-- fixture: CREATE TABLE select5_t27(a27 INTEGER PRIMARY KEY, b27 INTEGER, x27 VARCHAR(40));
-- fixture: CREATE TABLE select5_t28(a28 INTEGER PRIMARY KEY, b28 INTEGER, x28 VARCHAR(40));
-- fixture: CREATE TABLE select5_t29(a29 INTEGER PRIMARY KEY, b29 INTEGER, x29 VARCHAR(40));
-- fixture: CREATE TABLE select5_t30(a30 INTEGER PRIMARY KEY, b30 INTEGER, x30 VARCHAR(40));
-- fixture: CREATE TABLE select5_t31(a31 INTEGER PRIMARY KEY, b31 INTEGER, x31 VARCHAR(40));
-- fixture: CREATE TABLE select5_t32(a32 INTEGER PRIMARY KEY, b32 INTEGER, x32 VARCHAR(40));
-- fixture: CREATE TABLE select5_t33(a33 INTEGER PRIMARY KEY, b33 INTEGER, x33 VARCHAR(40));
-- fixture: CREATE TABLE select5_t34(a34 INTEGER PRIMARY KEY, b34 INTEGER, x34 VARCHAR(40));
-- fixture: CREATE TABLE select5_t35(a35 INTEGER PRIMARY KEY, b35 INTEGER, x35 VARCHAR(40));
-- fixture: CREATE TABLE select5_t36(a36 INTEGER PRIMARY KEY, b36 INTEGER, x36 VARCHAR(40));
-- fixture: CREATE TABLE select5_t37(a37 INTEGER PRIMARY KEY, b37 INTEGER, x37 VARCHAR(40));
-- fixture: CREATE TABLE select5_t38(a38 INTEGER PRIMARY KEY, b38 INTEGER, x38 VARCHAR(40));
-- fixture: CREATE TABLE select5_t39(a39 INTEGER PRIMARY KEY, b39 INTEGER, x39 VARCHAR(40));
-- fixture: CREATE TABLE select5_t40(a40 INTEGER PRIMARY KEY, b40 INTEGER, x40 VARCHAR(40));
-- fixture: CREATE TABLE select5_t41(a41 INTEGER PRIMARY KEY, b41 INTEGER, x41 VARCHAR(40));
-- fixture: CREATE TABLE select5_t42(a42 INTEGER PRIMARY KEY, b42 INTEGER, x42 VARCHAR(40));
-- fixture: CREATE TABLE select5_t43(a43 INTEGER PRIMARY KEY, b43 INTEGER, x43 VARCHAR(40));
-- fixture: CREATE TABLE select5_t44(a44 INTEGER PRIMARY KEY, b44 INTEGER, x44 VARCHAR(40));
-- fixture: CREATE TABLE select5_t45(a45 INTEGER PRIMARY KEY, b45 INTEGER, x45 VARCHAR(40));
-- fixture: CREATE TABLE select5_t46(a46 INTEGER PRIMARY KEY, b46 INTEGER, x46 VARCHAR(40));
-- fixture: CREATE TABLE select5_t47(a47 INTEGER PRIMARY KEY, b47 INTEGER, x47 VARCHAR(40));
-- fixture: CREATE TABLE select5_t48(a48 INTEGER PRIMARY KEY, b48 INTEGER, x48 VARCHAR(40));
-- fixture: CREATE TABLE select5_t49(a49 INTEGER PRIMARY KEY, b49 INTEGER, x49 VARCHAR(40));
-- fixture: CREATE TABLE select5_t50(a50 INTEGER PRIMARY KEY, b50 INTEGER, x50 VARCHAR(40));
-- fixture: CREATE TABLE select5_t51(a51 INTEGER PRIMARY KEY, b51 INTEGER, x51 VARCHAR(40));
-- fixture: CREATE TABLE select5_t52(a52 INTEGER PRIMARY KEY, b52 INTEGER, x52 VARCHAR(40));
-- fixture: CREATE TABLE select5_t53(a53 INTEGER PRIMARY KEY, b53 INTEGER, x53 VARCHAR(40));
-- fixture: CREATE TABLE select5_t54(a54 INTEGER PRIMARY KEY, b54 INTEGER, x54 VARCHAR(40));
-- fixture: CREATE TABLE select5_t55(a55 INTEGER PRIMARY KEY, b55 INTEGER, x55 VARCHAR(40));
-- fixture: CREATE TABLE select5_t56(a56 INTEGER PRIMARY KEY, b56 INTEGER, x56 VARCHAR(40));
-- fixture: CREATE TABLE select5_t57(a57 INTEGER PRIMARY KEY, b57 INTEGER, x57 VARCHAR(40));
-- fixture: CREATE TABLE select5_t58(a58 INTEGER PRIMARY KEY, b58 INTEGER, x58 VARCHAR(40));
-- fixture: CREATE TABLE select5_t59(a59 INTEGER PRIMARY KEY, b59 INTEGER, x59 VARCHAR(40));
-- fixture: CREATE TABLE select5_t60(a60 INTEGER PRIMARY KEY, b60 INTEGER, x60 VARCHAR(40));
-- fixture: CREATE TABLE select5_t61(a61 INTEGER PRIMARY KEY, b61 INTEGER, x61 VARCHAR(40));
-- fixture: CREATE TABLE select5_t62(a62 INTEGER PRIMARY KEY, b62 INTEGER, x62 VARCHAR(40));
-- fixture: CREATE TABLE select5_t63(a63 INTEGER PRIMARY KEY, b63 INTEGER, x63 VARCHAR(40));
-- fixture: CREATE TABLE select5_t64(a64 INTEGER PRIMARY KEY, b64 INTEGER, x64 VARCHAR(40));
-- fixture: INSERT INTO select5_t1 VALUES (1,1,'table t1 row 1'), (2,9,'table t1 row 2'), (3,8,'table t1 row 3'),
-- fixture: (4,4,'table t1 row 4'), (5,2,'table t1 row 5'), (6,3,'table t1 row 6'), (7,6,'table t1 row 7'),
-- fixture: (8,7,'table t1 row 8'), (9,10,'table t1 row 9'), (10,5,'table t1 row 10');
-- fixture: INSERT INTO select5_t2 VALUES (1,7,'table t2 row 1'), (2,5,'table t2 row 2'), (3,9,'table t2 row 3'),
-- fixture: (4,3,'table t2 row 4'), (5,2,'table t2 row 5'), (6,10,'table t2 row 6'), (7,8,'table t2 row 7'),
-- fixture: (8,6,'table t2 row 8'), (9,4,'table t2 row 9'), (10,1,'table t2 row 10');
-- fixture: INSERT INTO select5_t3 VALUES (1,6,'table t3 row 1'), (2,8,'table t3 row 2'), (3,3,'table t3 row 3'),
-- fixture: (4,2,'table t3 row 4'), (5,4,'table t3 row 5'), (6,5,'table t3 row 6'), (7,9,'table t3 row 7'),
-- fixture: (8,10,'table t3 row 8'), (9,1,'table t3 row 9'), (10,7,'table t3 row 10');
-- fixture: INSERT INTO select5_t4 VALUES (1,2,'table t4 row 1'), (2,6,'table t4 row 2'), (3,10,'table t4 row 3'),
-- fixture: (4,4,'table t4 row 4'), (5,1,'table t4 row 5'), (6,8,'table t4 row 6'), (7,7,'table t4 row 7'),
-- fixture: (8,5,'table t4 row 8'), (9,3,'table t4 row 9'), (10,9,'table t4 row 10');
-- fixture: INSERT INTO select5_t5 VALUES (1,9,'table t5 row 1'), (2,5,'table t5 row 2'), (3,10,'table t5 row 3'),
-- fixture: (4,7,'table t5 row 4'), (5,4,'table t5 row 5'), (6,2,'table t5 row 6'), (7,1,'table t5 row 7'),
-- fixture: (8,8,'table t5 row 8'), (9,3,'table t5 row 9'), (10,6,'table t5 row 10');
-- fixture: INSERT INTO select5_t6 VALUES (1,2,'table t6 row 1'), (2,5,'table t6 row 2'), (3,9,'table t6 row 3'),
-- fixture: (4,3,'table t6 row 4'), (5,1,'table t6 row 5'), (6,8,'table t6 row 6'), (7,10,'table t6 row 7'),
-- fixture: (8,6,'table t6 row 8'), (9,4,'table t6 row 9'), (10,7,'table t6 row 10');
-- fixture: INSERT INTO select5_t7 VALUES (1,1,'table t7 row 1'), (2,5,'table t7 row 2'), (3,3,'table t7 row 3'),
-- fixture: (4,9,'table t7 row 4'), (5,8,'table t7 row 5'), (6,4,'table t7 row 6'), (7,2,'table t7 row 7'),
-- fixture: (8,10,'table t7 row 8'), (9,6,'table t7 row 9'), (10,7,'table t7 row 10');
-- fixture: INSERT INTO select5_t8 VALUES (1,3,'table t8 row 1'), (2,10,'table t8 row 2'), (3,8,'table t8 row 3'),
-- fixture: (4,6,'table t8 row 4'), (5,7,'table t8 row 5'), (6,4,'table t8 row 6'), (7,2,'table t8 row 7'),
-- fixture: (8,9,'table t8 row 8'), (9,5,'table t8 row 9'), (10,1,'table t8 row 10');
-- fixture: INSERT INTO select5_t9 VALUES (1,3,'table t9 row 1'), (2,4,'table t9 row 2'), (3,6,'table t9 row 3'),
-- fixture: (4,5,'table t9 row 4'), (5,9,'table t9 row 5'), (6,7,'table t9 row 6'), (7,2,'table t9 row 7'),
-- fixture: (8,1,'table t9 row 8'), (9,10,'table t9 row 9'), (10,8,'table t9 row 10');
-- fixture: INSERT INTO select5_t10 VALUES (1,8,'table t10 row 1'), (2,10,'table t10 row 2'), (3,7,'table t10 row 3'),
-- fixture: (4,1,'table t10 row 4'), (5,5,'table t10 row 5'), (6,4,'table t10 row 6'), (7,3,'table t10 row 7'),
-- fixture: (8,9,'table t10 row 8'), (9,6,'table t10 row 9'), (10,2,'table t10 row 10');
-- fixture: INSERT INTO select5_t11 VALUES (1,5,'table t11 row 1'), (2,8,'table t11 row 2'), (3,3,'table t11 row 3'),
-- fixture: (4,1,'table t11 row 4'), (5,4,'table t11 row 5'), (6,7,'table t11 row 6'), (7,6,'table t11 row 7'),
-- fixture: (8,9,'table t11 row 8'), (9,2,'table t11 row 9'), (10,10,'table t11 row 10');
-- fixture: INSERT INTO select5_t12 VALUES (1,4,'table t12 row 1'), (2,2,'table t12 row 2'), (3,5,'table t12 row 3'),
-- fixture: (4,6,'table t12 row 4'), (5,9,'table t12 row 5'), (6,7,'table t12 row 6'), (7,10,'table t12 row 7'),
-- fixture: (8,1,'table t12 row 8'), (9,8,'table t12 row 9'), (10,3,'table t12 row 10');
-- fixture: INSERT INTO select5_t13 VALUES (1,10,'table t13 row 1'), (2,7,'table t13 row 2'), (3,6,'table t13 row 3'),
-- fixture: (4,2,'table t13 row 4'), (5,8,'table t13 row 5'), (6,4,'table t13 row 6'), (7,1,'table t13 row 7'),
-- fixture: (8,9,'table t13 row 8'), (9,3,'table t13 row 9'), (10,5,'table t13 row 10');
-- fixture: INSERT INTO select5_t14 VALUES (1,5,'table t14 row 1'), (2,3,'table t14 row 2'), (3,9,'table t14 row 3'),
-- fixture: (4,7,'table t14 row 4'), (5,4,'table t14 row 5'), (6,1,'table t14 row 6'), (7,8,'table t14 row 7'),
-- fixture: (8,2,'table t14 row 8'), (9,10,'table t14 row 9'), (10,6,'table t14 row 10');
-- fixture: INSERT INTO select5_t15 VALUES (1,7,'table t15 row 1'), (2,1,'table t15 row 2'), (3,5,'table t15 row 3'),
-- fixture: (4,2,'table t15 row 4'), (5,4,'table t15 row 5'), (6,6,'table t15 row 6'), (7,3,'table t15 row 7'),
-- fixture: (8,10,'table t15 row 8'), (9,9,'table t15 row 9'), (10,8,'table t15 row 10');
-- fixture: INSERT INTO select5_t16 VALUES (1,5,'table t16 row 1'), (2,3,'table t16 row 2'), (3,4,'table t16 row 3'),
-- fixture: (4,7,'table t16 row 4'), (5,6,'table t16 row 5'), (6,9,'table t16 row 6'), (7,2,'table t16 row 7'),
-- fixture: (8,10,'table t16 row 8'), (9,8,'table t16 row 9'), (10,1,'table t16 row 10');
-- fixture: INSERT INTO select5_t17 VALUES (1,7,'table t17 row 1'), (2,2,'table t17 row 2'), (3,3,'table t17 row 3'),
-- fixture: (4,1,'table t17 row 4'), (5,4,'table t17 row 5'), (6,5,'table t17 row 6'), (7,8,'table t17 row 7'),
-- fixture: (8,9,'table t17 row 8'), (9,6,'table t17 row 9'), (10,10,'table t17 row 10');
-- fixture: INSERT INTO select5_t18 VALUES (1,1,'table t18 row 1'), (2,8,'table t18 row 2'), (3,3,'table t18 row 3'),
-- fixture: (4,5,'table t18 row 4'), (5,10,'table t18 row 5'), (6,6,'table t18 row 6'), (7,9,'table t18 row 7'),
-- fixture: (8,7,'table t18 row 8'), (9,2,'table t18 row 9'), (10,4,'table t18 row 10');
-- fixture: INSERT INTO select5_t19 VALUES (1,4,'table t19 row 1'), (2,7,'table t19 row 2'), (3,2,'table t19 row 3'),
-- fixture: (4,6,'table t19 row 4'), (5,9,'table t19 row 5'), (6,10,'table t19 row 6'), (7,1,'table t19 row 7'),
-- fixture: (8,5,'table t19 row 8'), (9,8,'table t19 row 9'), (10,3,'table t19 row 10');
-- fixture: INSERT INTO select5_t20 VALUES (1,10,'table t20 row 1'), (2,9,'table t20 row 2'), (3,3,'table t20 row 3'),
-- fixture: (4,7,'table t20 row 4'), (5,6,'table t20 row 5'), (6,2,'table t20 row 6'), (7,1,'table t20 row 7'),
-- fixture: (8,4,'table t20 row 8'), (9,5,'table t20 row 9'), (10,8,'table t20 row 10');
-- fixture: INSERT INTO select5_t21 VALUES (1,7,'table t21 row 1'), (2,9,'table t21 row 2'), (3,6,'table t21 row 3'),
-- fixture: (4,3,'table t21 row 4'), (5,5,'table t21 row 5'), (6,4,'table t21 row 6'), (7,1,'table t21 row 7'),
-- fixture: (8,10,'table t21 row 8'), (9,8,'table t21 row 9'), (10,2,'table t21 row 10');
-- fixture: INSERT INTO select5_t22 VALUES (1,7,'table t22 row 1'), (2,3,'table t22 row 2'), (3,6,'table t22 row 3'),
-- fixture: (4,4,'table t22 row 4'), (5,2,'table t22 row 5'), (6,8,'table t22 row 6'), (7,9,'table t22 row 7'),
-- fixture: (8,10,'table t22 row 8'), (9,5,'table t22 row 9'), (10,1,'table t22 row 10');
-- fixture: INSERT INTO select5_t23 VALUES (1,9,'table t23 row 1'), (2,4,'table t23 row 2'), (3,2,'table t23 row 3'),
-- fixture: (4,8,'table t23 row 4'), (5,3,'table t23 row 5'), (6,6,'table t23 row 6'), (7,7,'table t23 row 7'),
-- fixture: (8,5,'table t23 row 8'), (9,10,'table t23 row 9'), (10,1,'table t23 row 10');
-- fixture: INSERT INTO select5_t24 VALUES (1,10,'table t24 row 1'), (2,3,'table t24 row 2'), (3,8,'table t24 row 3'),
-- fixture: (4,2,'table t24 row 4'), (5,5,'table t24 row 5'), (6,4,'table t24 row 6'), (7,6,'table t24 row 7'),
-- fixture: (8,9,'table t24 row 8'), (9,1,'table t24 row 9'), (10,7,'table t24 row 10');
-- fixture: INSERT INTO select5_t25 VALUES (1,7,'table t25 row 1'), (2,6,'table t25 row 2'), (3,5,'table t25 row 3'),
-- fixture: (4,1,'table t25 row 4'), (5,8,'table t25 row 5'), (6,9,'table t25 row 6'), (7,3,'table t25 row 7'),
-- fixture: (8,2,'table t25 row 8'), (9,4,'table t25 row 9'), (10,10,'table t25 row 10');
-- fixture: INSERT INTO select5_t26 VALUES (1,2,'table t26 row 1'), (2,7,'table t26 row 2'), (3,5,'table t26 row 3'),
-- fixture: (4,1,'table t26 row 4'), (5,8,'table t26 row 5'), (6,6,'table t26 row 6'), (7,4,'table t26 row 7'),
-- fixture: (8,9,'table t26 row 8'), (9,3,'table t26 row 9'), (10,10,'table t26 row 10');
-- fixture: INSERT INTO select5_t27 VALUES (1,8,'table t27 row 1'), (2,3,'table t27 row 2'), (3,6,'table t27 row 3'),
-- fixture: (4,7,'table t27 row 4'), (5,4,'table t27 row 5'), (6,2,'table t27 row 6'), (7,10,'table t27 row 7'),
-- fixture: (8,9,'table t27 row 8'), (9,5,'table t27 row 9'), (10,1,'table t27 row 10');
-- fixture: INSERT INTO select5_t28 VALUES (1,6,'table t28 row 1'), (2,10,'table t28 row 2'), (3,2,'table t28 row 3'),
-- fixture: (4,4,'table t28 row 4'), (5,5,'table t28 row 5'), (6,9,'table t28 row 6'), (7,3,'table t28 row 7'),
-- fixture: (8,8,'table t28 row 8'), (9,7,'table t28 row 9'), (10,1,'table t28 row 10');
-- fixture: INSERT INTO select5_t29 VALUES (1,4,'table t29 row 1'), (2,2,'table t29 row 2'), (3,9,'table t29 row 3'),
-- fixture: (4,8,'table t29 row 4'), (5,10,'table t29 row 5'), (6,3,'table t29 row 6'), (7,7,'table t29 row 7'),
-- fixture: (8,6,'table t29 row 8'), (9,5,'table t29 row 9'), (10,1,'table t29 row 10');
-- fixture: INSERT INTO select5_t30 VALUES (1,5,'table t30 row 1'), (2,6,'table t30 row 2'), (3,10,'table t30 row 3'),
-- fixture: (4,3,'table t30 row 4'), (5,7,'table t30 row 5'), (6,4,'table t30 row 6'), (7,9,'table t30 row 7'),
-- fixture: (8,8,'table t30 row 8'), (9,2,'table t30 row 9'), (10,1,'table t30 row 10');
-- fixture: INSERT INTO select5_t31 VALUES (1,1,'table t31 row 1'), (2,6,'table t31 row 2'), (3,4,'table t31 row 3'),
-- fixture: (4,8,'table t31 row 4'), (5,2,'table t31 row 5'), (6,9,'table t31 row 6'), (7,7,'table t31 row 7'),
-- fixture: (8,3,'table t31 row 8'), (9,5,'table t31 row 9'), (10,10,'table t31 row 10');
-- fixture: INSERT INTO select5_t32 VALUES (1,10,'table t32 row 1'), (2,2,'table t32 row 2'), (3,6,'table t32 row 3'),
-- fixture: (4,3,'table t32 row 4'), (5,4,'table t32 row 5'), (6,1,'table t32 row 6'), (7,7,'table t32 row 7'),
-- fixture: (8,5,'table t32 row 8'), (9,9,'table t32 row 9'), (10,8,'table t32 row 10');
-- fixture: INSERT INTO select5_t33 VALUES (1,8,'table t33 row 1'), (2,4,'table t33 row 2'), (3,5,'table t33 row 3'),
-- fixture: (4,1,'table t33 row 4'), (5,2,'table t33 row 5'), (6,10,'table t33 row 6'), (7,3,'table t33 row 7'),
-- fixture: (8,6,'table t33 row 8'), (9,7,'table t33 row 9'), (10,9,'table t33 row 10');
-- fixture: INSERT INTO select5_t34 VALUES (1,10,'table t34 row 1'), (2,1,'table t34 row 2'), (3,6,'table t34 row 3'),
-- fixture: (4,5,'table t34 row 4'), (5,9,'table t34 row 5'), (6,8,'table t34 row 6'), (7,2,'table t34 row 7'),
-- fixture: (8,4,'table t34 row 8'), (9,3,'table t34 row 9'), (10,7,'table t34 row 10');
-- fixture: INSERT INTO select5_t35 VALUES (1,3,'table t35 row 1'), (2,7,'table t35 row 2'), (3,6,'table t35 row 3'),
-- fixture: (4,5,'table t35 row 4'), (5,1,'table t35 row 5'), (6,4,'table t35 row 6'), (7,2,'table t35 row 7'),
-- fixture: (8,10,'table t35 row 8'), (9,8,'table t35 row 9'), (10,9,'table t35 row 10');
-- fixture: INSERT INTO select5_t36 VALUES (1,7,'table t36 row 1'), (2,8,'table t36 row 2'), (3,6,'table t36 row 3'),
-- fixture: (4,4,'table t36 row 4'), (5,9,'table t36 row 5'), (6,1,'table t36 row 6'), (7,2,'table t36 row 7'),
-- fixture: (8,3,'table t36 row 8'), (9,5,'table t36 row 9'), (10,10,'table t36 row 10');
-- fixture: INSERT INTO select5_t37 VALUES (1,1,'table t37 row 1'), (2,9,'table t37 row 2'), (3,7,'table t37 row 3'),
-- fixture: (4,3,'table t37 row 4'), (5,8,'table t37 row 5'), (6,6,'table t37 row 6'), (7,5,'table t37 row 7'),
-- fixture: (8,2,'table t37 row 8'), (9,10,'table t37 row 9'), (10,4,'table t37 row 10');
-- fixture: INSERT INTO select5_t38 VALUES (1,2,'table t38 row 1'), (2,10,'table t38 row 2'), (3,5,'table t38 row 3'),
-- fixture: (4,6,'table t38 row 4'), (5,4,'table t38 row 5'), (6,1,'table t38 row 6'), (7,7,'table t38 row 7'),
-- fixture: (8,8,'table t38 row 8'), (9,9,'table t38 row 9'), (10,3,'table t38 row 10');
-- fixture: INSERT INTO select5_t39 VALUES (1,9,'table t39 row 1'), (2,2,'table t39 row 2'), (3,3,'table t39 row 3'),
-- fixture: (4,10,'table t39 row 4'), (5,4,'table t39 row 5'), (6,7,'table t39 row 6'), (7,6,'table t39 row 7'),
-- fixture: (8,5,'table t39 row 8'), (9,1,'table t39 row 9'), (10,8,'table t39 row 10');
-- fixture: INSERT INTO select5_t40 VALUES (1,4,'table t40 row 1'), (2,3,'table t40 row 2'), (3,10,'table t40 row 3'),
-- fixture: (4,7,'table t40 row 4'), (5,8,'table t40 row 5'), (6,5,'table t40 row 6'), (7,6,'table t40 row 7'),
-- fixture: (8,2,'table t40 row 8'), (9,9,'table t40 row 9'), (10,1,'table t40 row 10');
-- fixture: INSERT INTO select5_t41 VALUES (1,6,'table t41 row 1'), (2,1,'table t41 row 2'), (3,3,'table t41 row 3'),
-- fixture: (4,2,'table t41 row 4'), (5,9,'table t41 row 5'), (6,5,'table t41 row 6'), (7,8,'table t41 row 7'),
-- fixture: (8,7,'table t41 row 8'), (9,10,'table t41 row 9'), (10,4,'table t41 row 10');
-- fixture: INSERT INTO select5_t42 VALUES (1,10,'table t42 row 1'), (2,3,'table t42 row 2'), (3,7,'table t42 row 3'),
-- fixture: (4,6,'table t42 row 4'), (5,8,'table t42 row 5'), (6,2,'table t42 row 6'), (7,5,'table t42 row 7'),
-- fixture: (8,9,'table t42 row 8'), (9,1,'table t42 row 9'), (10,4,'table t42 row 10');
-- fixture: INSERT INTO select5_t43 VALUES (1,2,'table t43 row 1'), (2,3,'table t43 row 2'), (3,8,'table t43 row 3'),
-- fixture: (4,5,'table t43 row 4'), (5,10,'table t43 row 5'), (6,6,'table t43 row 6'), (7,4,'table t43 row 7'),
-- fixture: (8,1,'table t43 row 8'), (9,9,'table t43 row 9'), (10,7,'table t43 row 10');
-- fixture: INSERT INTO select5_t44 VALUES (1,8,'table t44 row 1'), (2,10,'table t44 row 2'), (3,5,'table t44 row 3'),
-- fixture: (4,3,'table t44 row 4'), (5,9,'table t44 row 5'), (6,6,'table t44 row 6'), (7,2,'table t44 row 7'),
-- fixture: (8,7,'table t44 row 8'), (9,1,'table t44 row 9'), (10,4,'table t44 row 10');
-- fixture: INSERT INTO select5_t45 VALUES (1,2,'table t45 row 1'), (2,4,'table t45 row 2'), (3,10,'table t45 row 3'),
-- fixture: (4,9,'table t45 row 4'), (5,8,'table t45 row 5'), (6,7,'table t45 row 6'), (7,3,'table t45 row 7'),
-- fixture: (8,5,'table t45 row 8'), (9,1,'table t45 row 9'), (10,6,'table t45 row 10');
-- fixture: INSERT INTO select5_t46 VALUES (1,1,'table t46 row 1'), (2,8,'table t46 row 2'), (3,7,'table t46 row 3'),
-- fixture: (4,5,'table t46 row 4'), (5,9,'table t46 row 5'), (6,4,'table t46 row 6'), (7,2,'table t46 row 7'),
-- fixture: (8,10,'table t46 row 8'), (9,6,'table t46 row 9'), (10,3,'table t46 row 10');
-- fixture: INSERT INTO select5_t47 VALUES (1,10,'table t47 row 1'), (2,7,'table t47 row 2'), (3,6,'table t47 row 3'),
-- fixture: (4,9,'table t47 row 4'), (5,1,'table t47 row 5'), (6,4,'table t47 row 6'), (7,2,'table t47 row 7'),
-- fixture: (8,3,'table t47 row 8'), (9,5,'table t47 row 9'), (10,8,'table t47 row 10');
-- fixture: INSERT INTO select5_t48 VALUES (1,5,'table t48 row 1'), (2,9,'table t48 row 2'), (3,3,'table t48 row 3'),
-- fixture: (4,6,'table t48 row 4'), (5,2,'table t48 row 5'), (6,1,'table t48 row 6'), (7,7,'table t48 row 7'),
-- fixture: (8,8,'table t48 row 8'), (9,10,'table t48 row 9'), (10,4,'table t48 row 10');
-- fixture: INSERT INTO select5_t49 VALUES (1,9,'table t49 row 1'), (2,10,'table t49 row 2'), (3,4,'table t49 row 3'),
-- fixture: (4,6,'table t49 row 4'), (5,5,'table t49 row 5'), (6,2,'table t49 row 6'), (7,3,'table t49 row 7'),
-- fixture: (8,1,'table t49 row 8'), (9,8,'table t49 row 9'), (10,7,'table t49 row 10');
-- fixture: INSERT INTO select5_t50 VALUES (1,8,'table t50 row 1'), (2,4,'table t50 row 2'), (3,6,'table t50 row 3'),
-- fixture: (4,9,'table t50 row 4'), (5,2,'table t50 row 5'), (6,7,'table t50 row 6'), (7,1,'table t50 row 7'),
-- fixture: (8,3,'table t50 row 8'), (9,5,'table t50 row 9'), (10,10,'table t50 row 10');
-- fixture: INSERT INTO select5_t51 VALUES (1,5,'table t51 row 1'), (2,3,'table t51 row 2'), (3,10,'table t51 row 3'),
-- fixture: (4,7,'table t51 row 4'), (5,6,'table t51 row 5'), (6,2,'table t51 row 6'), (7,9,'table t51 row 7'),
-- fixture: (8,4,'table t51 row 8'), (9,8,'table t51 row 9'), (10,1,'table t51 row 10');
-- fixture: INSERT INTO select5_t52 VALUES (1,5,'table t52 row 1'), (2,8,'table t52 row 2'), (3,6,'table t52 row 3'),
-- fixture: (4,3,'table t52 row 4'), (5,4,'table t52 row 5'), (6,10,'table t52 row 6'), (7,7,'table t52 row 7'),
-- fixture: (8,1,'table t52 row 8'), (9,9,'table t52 row 9'), (10,2,'table t52 row 10');
-- fixture: INSERT INTO select5_t53 VALUES (1,8,'table t53 row 1'), (2,9,'table t53 row 2'), (3,5,'table t53 row 3'),
-- fixture: (4,2,'table t53 row 4'), (5,1,'table t53 row 5'), (6,6,'table t53 row 6'), (7,10,'table t53 row 7'),
-- fixture: (8,3,'table t53 row 8'), (9,7,'table t53 row 9'), (10,4,'table t53 row 10');
-- fixture: INSERT INTO select5_t54 VALUES (1,6,'table t54 row 1'), (2,7,'table t54 row 2'), (3,2,'table t54 row 3'),
-- fixture: (4,9,'table t54 row 4'), (5,8,'table t54 row 5'), (6,5,'table t54 row 6'), (7,4,'table t54 row 7'),
-- fixture: (8,1,'table t54 row 8'), (9,10,'table t54 row 9'), (10,3,'table t54 row 10');
-- fixture: INSERT INTO select5_t55 VALUES (1,1,'table t55 row 1'), (2,3,'table t55 row 2'), (3,7,'table t55 row 3'),
-- fixture: (4,9,'table t55 row 4'), (5,5,'table t55 row 5'), (6,4,'table t55 row 6'), (7,10,'table t55 row 7'),
-- fixture: (8,8,'table t55 row 8'), (9,6,'table t55 row 9'), (10,2,'table t55 row 10');
-- fixture: INSERT INTO select5_t56 VALUES (1,7,'table t56 row 1'), (2,3,'table t56 row 2'), (3,6,'table t56 row 3'),
-- fixture: (4,9,'table t56 row 4'), (5,2,'table t56 row 5'), (6,8,'table t56 row 6'), (7,5,'table t56 row 7'),
-- fixture: (8,1,'table t56 row 8'), (9,10,'table t56 row 9'), (10,4,'table t56 row 10');
-- fixture: INSERT INTO select5_t57 VALUES (1,9,'table t57 row 1'), (2,5,'table t57 row 2'), (3,4,'table t57 row 3'),
-- fixture: (4,8,'table t57 row 4'), (5,2,'table t57 row 5'), (6,3,'table t57 row 6'), (7,10,'table t57 row 7'),
-- fixture: (8,7,'table t57 row 8'), (9,1,'table t57 row 9'), (10,6,'table t57 row 10');
-- fixture: INSERT INTO select5_t58 VALUES (1,10,'table t58 row 1'), (2,3,'table t58 row 2'), (3,2,'table t58 row 3'),
-- fixture: (4,8,'table t58 row 4'), (5,4,'table t58 row 5'), (6,1,'table t58 row 6'), (7,5,'table t58 row 7'),
-- fixture: (8,6,'table t58 row 8'), (9,7,'table t58 row 9'), (10,9,'table t58 row 10');
-- fixture: INSERT INTO select5_t59 VALUES (1,9,'table t59 row 1'), (2,10,'table t59 row 2'), (3,4,'table t59 row 3'),
-- fixture: (4,2,'table t59 row 4'), (5,1,'table t59 row 5'), (6,3,'table t59 row 6'), (7,7,'table t59 row 7'),
-- fixture: (8,5,'table t59 row 8'), (9,8,'table t59 row 9'), (10,6,'table t59 row 10');
-- fixture: INSERT INTO select5_t60 VALUES (1,8,'table t60 row 1'), (2,10,'table t60 row 2'), (3,1,'table t60 row 3'),
-- fixture: (4,7,'table t60 row 4'), (5,5,'table t60 row 5'), (6,9,'table t60 row 6'), (7,3,'table t60 row 7'),
-- fixture: (8,2,'table t60 row 8'), (9,6,'table t60 row 9'), (10,4,'table t60 row 10');
-- fixture: INSERT INTO select5_t61 VALUES (1,9,'table t61 row 1'), (2,1,'table t61 row 2'), (3,7,'table t61 row 3'),
-- fixture: (4,4,'table t61 row 4'), (5,2,'table t61 row 5'), (6,5,'table t61 row 6'), (7,8,'table t61 row 7'),
-- fixture: (8,10,'table t61 row 8'), (9,3,'table t61 row 9'), (10,6,'table t61 row 10');
-- fixture: INSERT INTO select5_t62 VALUES (1,10,'table t62 row 1'), (2,1,'table t62 row 2'), (3,2,'table t62 row 3'),
-- fixture: (4,3,'table t62 row 4'), (5,5,'table t62 row 5'), (6,7,'table t62 row 6'), (7,8,'table t62 row 7'),
-- fixture: (8,6,'table t62 row 8'), (9,9,'table t62 row 9'), (10,4,'table t62 row 10');
-- fixture: INSERT INTO select5_t63 VALUES (1,4,'table t63 row 1'), (2,5,'table t63 row 2'), (3,1,'table t63 row 3'),
-- fixture: (4,9,'table t63 row 4'), (5,6,'table t63 row 5'), (6,2,'table t63 row 6'), (7,10,'table t63 row 7'),
-- fixture: (8,8,'table t63 row 8'), (9,3,'table t63 row 9'), (10,7,'table t63 row 10');
-- fixture: INSERT INTO select5_t64 VALUES (1,4,'table t64 row 1'), (2,2,'table t64 row 2'), (3,6,'table t64 row 3'),
-- fixture: (4,10,'table t64 row 4'), (5,9,'table t64 row 5'), (6,1,'table t64 row 6'), (7,5,'table t64 row 7'),
-- fixture: (8,7,'table t64 row 8'), (9,8,'table t64 row 9'), (10,3,'table t64 row 10');
