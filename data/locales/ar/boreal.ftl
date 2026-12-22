# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
# Boreal — العربية (Arabic RTL) Fluent Translation Bundle (ar)

app-title = مركز برمجيات بوريال
app-tagline = إدارة برمجيات فيدورا بسرعة وثقة عالية

# العدادات وصيغ الجمع العربية (CLDR: zero / one / two / few / many / other)
apps-count = { $count ->
    [zero] لا توجد تطبيقات
    [one] تطبيق واحد
    [two] تطبيقان
    [few] { $count } تطبيقات
    [many] { $count } تطبيقاً
   *[other] { $count } تطبيق
}

installed-apps-count = { $count ->
    [zero] لا توجد تطبيقات مثبّتة
    [one] تطبيق مثبّت واحد
    [two] تطبيقان مثبّتان
    [few] { $count } تطبيقات مثبّتة
    [many] { $count } تطبيقاً مثبّتاً
   *[other] { $count } تطبيق مثبّت
}

packages-count = { $count ->
    [zero] لا توجد حزم
    [one] حزمة واحدة
    [two] حزمتان
    [few] { $count } حزم
    [many] { $count } حزمةً
   *[other] { $count } حزمة
}

search-results-count = { $count ->
    [zero] لم يتم العثور على تطبيقات مطابقة
    [one] تطبيق مطابق واحد
    [two] تطبيقان مطابقان
    [few] { $count } تطبيقات مطابقة
    [many] { $count } تطبيقاً مطابقاً
   *[other] { $count } تطبيق مطابق
}

updates-available = { $count ->
    [zero] النظام محدّث بالكامل
    [one] تحديث واحد متاح
    [two] تحديثان متاحان
    [few] { $count } تحديثات متاحة
    [many] { $count } تحديثاً متاحاً
   *[other] { $count } تحديث متاح
}

security-updates-available = { $count ->
    [zero] لا توجد تحديثات أمنية معلّقة
    [one] تحديث أمني واحد متاح
    [two] تحديثان أمنيان متاحان
    [few] { $count } تحديثات أمنية متاحة
    [many] { $count } تحديثاً أمنياً متاحاً
   *[other] { $count } تحديث أمني متاح
}

# مسارا التحديثات
lane1-title = تحديثات فورية (دون إعادة تشغيل)
lane1-subtitle = تطبيقات فلاتباك وأدوات سطر الأوامر التي تتحدّث فوراً
lane2-title = تحديثات النظام (تتطلّب إعادة تشغيل)
lane2-subtitle = النواة والتعريفات ومكتبات النظام الأساسية والبرنامج الثابت UEFI بأمان
reboot-required-banner = يلزم إعادة تشغيل النظام لتفعيل التحديثات المجهّزة

# مستويات الثقة (الأركان الأربعة)
trust-tier-1 = المستوى 1 · رسمي / برمجيات حرة موثّقة
trust-tier-2 = المستوى 2 · ملف تنفيذي رسمي موثّق
trust-tier-3 = المستوى 3 · حزمة مجتمعية
trust-tier-4 = المستوى 4 · مستودع طرف ثالث غير مراجع
trust-tier-5 = المستوى 5 · ملف محلي غير موثّق

# مستويات العزل (قانون منع المفارقة)
confinement-strict = عزل صارم (عبر البوابات فقط)
confinement-tight = عزل محدد النطاق
confinement-broad = عزل واسع النطاق
confinement-escape = وصول واسع للمضيف (قابل لتجاوز العزل)
confinement-host = حزمة غير معزولة على المضيف
confinement-unknown = عزل غير معروف (لا توجد بيانات وصفية)

# مخططات محطة العمل (Blueprints)
blueprint-drift-count = { $count ->
    [zero] محطة العمل مطابقة للمخطط بالكامل
    [one] تم رصد اختلاف واحد عن المخطط
    [two] تم رصد اختلافين عن المخطط
    [few] تم رصد { $count } اختلافات عن المخطط
    [many] تم رصد { $count } اختلافاً عن المخطط
   *[other] تم رصد { $count } اختلاف عن المخطط
}
blueprint-converged = محطة العمل متطابقة مع المخطط { $name }
blueprint-blocked-remote = تم حظر المخطط البعيد بواسطة سياسة الأمان: { $reason }
blueprint-apply-plan = خطة المطابقة للمخطط { $name }
blueprint-repo-confirm = يتطلّب تبديل المستودع { $repo } تأكيداً صريحاً من المسؤول

# البحث والتخزين وتلميحات سطر الأوامر
search-placeholder = ابحث عن التطبيقات أو أدوات CLI أو التنفيذيات أو المعاملات
storage-reclaimable = يمكن استرداد { $size } من بيئات التشغيل غير المستخدمة والبيانات اليتيمة
cli-command-hint = نفّذ الأمر { $cmd } في الطرفية
dry-run-banner = معاينة تجريبية — لن يتم إجراء أي تغييرات على النظام
